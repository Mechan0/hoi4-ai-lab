//! The interactive menu.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::OnceLock;

use indexmap::IndexMap;
use inquire::error::InquireError;
use inquire::validator::Validation;
use inquire::{Confirm, MultiSelect, Select, Text};
use regex::Regex;

use crate::add::{add_army, name_problem};
use crate::check::check;
use crate::config::Config;
use crate::conflicts::Conflicts;
use crate::decisions::read_decisions;
use crate::explain::explain;
use crate::files::in_mod;
use crate::game::Game;
use crate::generate::generate;
use crate::nation::nation;
use crate::pdx::{parse, Failure, Result};
use crate::report::{read_saves, read_timeline};
use crate::run::{
    own_saves, run_tests, runs_problem, test_batches, test_saves, year_problem, BatchInfo, RunInfo,
    TestOptions,
};
use crate::version::version_name;

const PAGE_SIZE: usize = 15;

#[derive(Clone)]
struct Choice<T> {
    value: T,
    label: String,
}

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

fn choice<T>(value: T, description: &str, name: &str) -> Choice<T> {
    let label = if description.is_empty() {
        name.to_string()
    } else {
        format!("{name}  ({description})")
    };
    Choice { value, label }
}

enum PromptOutcome<T> {
    Val(T),
    Cancelled,
}

fn handle_inquire<T>(res: std::result::Result<T, InquireError>) -> Result<PromptOutcome<T>> {
    match res {
        Ok(v) => Ok(PromptOutcome::Val(v)),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => {
            Ok(PromptOutcome::Cancelled)
        }
        Err(e) => Err(Failure(e.to_string())),
    }
}

macro_rules! ask {
    ($expr:expr) => {
        match handle_inquire($expr)? {
            PromptOutcome::Val(v) => v,
            PromptOutcome::Cancelled => return Ok(true),
        }
    };
}

/// A searchable list. Every word typed has to appear, in any order.
fn pick<T: Clone>(message: &str, choices: Vec<Choice<T>>) -> std::result::Result<T, InquireError> {
    let prompt = format!("{message} (type to search)");
    Select::new(&prompt, choices)
        .with_page_size(PAGE_SIZE)
        .prompt()
        .map(|c| c.value)
}

fn print_lines(lines: &[String]) {
    println!("\n{}\n", lines.join("\n"));
}

struct Loaded {
    config: Config,
    game: Game,
}

/// Read again for every action, so edits made while the menu is open count.
fn load() -> Result<Loaded> {
    let config = Config::load()?;
    let conflicts = Conflicts::load(&config.focuses())?;
    Ok(Loaded {
        config,
        game: Game::new(conflicts),
    })
}

/// One choice per template name. When names repeat, the last target with that name is used.
fn template_choices(conflicts: &Conflicts) -> Vec<Choice<String>> {
    let mut targets: IndexMap<String, String> = IndexMap::new();
    for group in &conflicts.groups {
        let rname = group.role_name();
        for t in &group.targets {
            targets.insert(t.name.clone(), rname.clone());
        }
    }
    targets
        .into_iter()
        .map(|(name, role)| choice(name.clone(), &format!("AI template, {role}"), &name))
        .collect()
}

fn unit_choices(game: &Game) -> Vec<Choice<String>> {
    let mut units: Vec<String> = game.units.keys().cloned().collect();
    units.sort();
    units
        .into_iter()
        .map(|u| choice(u.clone(), "battalion", &u))
        .collect()
}

fn country_clean_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // "countries/NCR - New California.txt" becomes New California.
    RE.get_or_init(|| Regex::new(r#"^"countries/(?:\w{3} - )?|\.txt"$"#).unwrap())
}

fn nation_choices(conflicts: &mut Conflicts) -> Result<Vec<Choice<String>>> {
    let mut owners = HashSet::new();
    for div in conflicts.starting_divisions() {
        if let Some(tag) = div.tag {
            owners.insert(tag);
        }
    }
    let countries = parse(
        &in_mod(&["common", "country_tags", "00_countries.txt"]),
        None,
    )?;
    let re = country_clean_re();
    let mut choices = Vec::new();
    for node in countries.nodes {
        if !owners.contains(&node.key) {
            continue;
        }
        let val = node.as_text().unwrap_or("");
        let name = re.replace_all(val, "");
        choices.push(choice(node.key.clone(), &name, &node.key));
    }
    Ok(choices)
}

fn explain_menu() -> Result<bool> {
    let data = load()?;
    let mut choices = vec![choice(String::new(), "", "Overview of every role")];
    for army in &data.config.armies {
        choices.push(choice(army.focus.clone(), "army type", &army.focus));
    }
    choices.extend(unit_choices(&data.game));
    choices.extend(template_choices(&data.game.conflicts));

    let name = ask!(pick("What should be explained?", choices));
    let arg = if name.is_empty() {
        None
    } else {
        Some(name.as_str())
    };
    print_lines(&explain(arg)?);
    Ok(false)
}

fn template_menu() -> Result<bool> {
    let mut data = load()?;
    let choices = template_choices(&data.game.conflicts);
    let tpl = ask!(pick("Which AI template?", choices));
    print_lines(&data.game.conflicts.match_template(&tpl)?);
    Ok(false)
}

fn nation_menu() -> Result<bool> {
    let mut data = load()?;
    let choices: Vec<Choice<String>> = nation_choices(&mut data.game.conflicts)?
        .into_iter()
        .filter(|c| data.game.start.contains_key(&c.value))
        .collect();
    let tag = ask!(pick("Which nation?", choices));
    print_lines(&nation(&tag)?);
    Ok(false)
}

fn prompt_runs(batch: &BatchInfo) -> std::result::Result<Vec<RunInfo>, InquireError> {
    if batch.runs.len() == 1 {
        return Ok(batch.runs.clone());
    }
    loop {
        let choices: Vec<Choice<RunInfo>> = batch
            .runs
            .iter()
            .map(|item| {
                let ver = version_name(&item.saves[0]);
                Choice {
                    value: item.clone(),
                    label: format!("run {}  (files {ver})", item.run),
                }
            })
            .collect();
        let defaults: Vec<usize> = (0..choices.len()).collect();
        let picked = MultiSelect::new("Which runs?", choices)
            .with_default(&defaults)
            .with_page_size(PAGE_SIZE)
            .prompt()?;
        if !picked.is_empty() {
            return Ok(picked.into_iter().map(|c| c.value).collect());
        }
        println!("pick at least one");
    }
}

fn prompt_which_nation() -> Result<PromptOutcome<Option<String>>> {
    let mut data = load()?;
    let mut choices = vec![choice(String::new(), "", "All of them")];
    choices.extend(nation_choices(&mut data.game.conflicts)?);
    match handle_inquire(pick("Which nation?", choices))? {
        PromptOutcome::Val(tag) => {
            if tag.is_empty() {
                Ok(PromptOutcome::Val(None))
            } else {
                Ok(PromptOutcome::Val(Some(tag)))
            }
        }
        PromptOutcome::Cancelled => Ok(PromptOutcome::Cancelled),
    }
}

#[derive(Clone)]
enum SaveSelection {
    Batch(BatchInfo),
    Single(PathBuf),
}

fn save_menu() -> Result<bool> {
    let batches: Vec<BatchInfo> = test_batches()
        .into_iter()
        .filter(|b| b.runs.len() > 1)
        .collect();
    let mut saves = test_saves();
    saves.extend(own_saves());
    if saves.is_empty() {
        return Err(Failure(
            "there are no saves, run a test game first".to_string(),
        ));
    }

    let mut choices: Vec<Choice<SaveSelection>> = batches
        .into_iter()
        .map(|b| {
            let title = format!("{}, {} runs", b.name, b.runs.len());
            choice(SaveSelection::Batch(b), "the last save of each run", &title)
        })
        .collect();
    for s in saves {
        choices.push(choice(SaveSelection::Single(s.file), &s.folder, &s.name));
    }

    let picked = ask!(pick("Which save?", choices));
    let files = match picked {
        SaveSelection::Single(f) => vec![f],
        SaveSelection::Batch(b) => {
            let runs = ask!(prompt_runs(&b));
            runs.into_iter()
                .filter_map(|r| r.saves.last().cloned())
                .collect()
        }
    };
    let tag = match prompt_which_nation()? {
        PromptOutcome::Val(t) => t,
        PromptOutcome::Cancelled => return Ok(true),
    };
    print_lines(&read_saves(&files, tag.as_deref())?);
    Ok(false)
}

fn timeline_menu() -> Result<bool> {
    let batches = test_batches();
    if batches.is_empty() {
        return Err(Failure(
            "there are no tests yet, run a test game first".to_string(),
        ));
    }
    let choices: Vec<Choice<BatchInfo>> = batches
        .into_iter()
        .map(|b| {
            let desc = format!("{} runs", b.runs.len());
            let name = b.name.clone();
            choice(b, &desc, &name)
        })
        .collect();
    let batch = ask!(pick("Which test?", choices));
    let runs = ask!(prompt_runs(&batch));
    let tag = match prompt_which_nation()? {
        PromptOutcome::Val(t) => t,
        PromptOutcome::Cancelled => return Ok(true),
    };
    print_lines(&read_timeline(&runs, tag.as_deref())?);
    Ok(false)
}

fn decisions_menu() -> Result<bool> {
    let batches = test_batches();
    if batches.is_empty() {
        return Err(Failure(
            "there are no tests yet, run a test game first".to_string(),
        ));
    }
    let choices: Vec<Choice<BatchInfo>> = batches
        .into_iter()
        .map(|b| {
            let desc = format!("{} runs", b.runs.len());
            let name = b.name.clone();
            choice(b, &desc, &name)
        })
        .collect();
    let batch = ask!(pick("Which test?", choices));
    let runs = ask!(prompt_runs(&batch));
    let tag = match prompt_which_nation()? {
        PromptOutcome::Val(t) => t,
        PromptOutcome::Cancelled => return Ok(true),
    };
    print_lines(&read_decisions(&runs, tag.as_deref()));
    Ok(false)
}

fn test_menu() -> Result<bool> {
    let mut data = load()?;
    let choices: Vec<Choice<String>> = nation_choices(&mut data.game.conflicts)?
        .into_iter()
        .filter(|c| data.game.start.contains_key(&c.value))
        .collect();
    let tag = ask!(pick("Which nation should it start as?", choices));

    let until = ask!(Text::new("Which year should it stop at?")
        .with_default("2280")
        .with_validator(|s: &str| match year_problem(s) {
            None => Ok(Validation::Valid),
            Some(msg) => Ok(Validation::Invalid(msg.into())),
        })
        .prompt());

    let runs = ask!(Text::new("How many times should it play it?")
        .with_default("1")
        .with_validator(|s: &str| match runs_problem(s) {
            None => Ok(Validation::Valid),
            Some(msg) => Ok(Validation::Invalid(msg.into())),
        })
        .prompt());

    let go = ask!(Confirm::new("This opens the game. Start it now?")
        .with_default(true)
        .prompt());
    if !go {
        return Ok(false);
    }

    let saves = run_tests(&TestOptions {
        tag,
        until,
        runs,
        every: "12".into(),
        game: None,
        dry: false,
    })?;
    if !saves.is_empty() {
        print_lines(&read_saves(&saves, None)?);
    }
    Ok(false)
}

fn add_menu() -> Result<bool> {
    let data = load()?;
    let taken: HashSet<&str> = data.config.armies.iter().map(|a| a.unit.as_str()).collect();
    let free: Vec<Choice<String>> = unit_choices(&data.game)
        .into_iter()
        .filter(|c| !taken.contains(c.value.as_str()))
        .collect();
    let unit = ask!(pick(
        "Which battalion should most of the army become?",
        free
    ));

    let focuses = data.config.focuses();
    let focus = ask!(Text::new("Name for the army type, such as skaters:")
        .with_validator(move |name: &str| {
            let valid_chars = !name.is_empty()
                && name.as_bytes()[0].is_ascii_lowercase()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !valid_chars {
                return Ok(Validation::Invalid(
                    "the name may only use lowercase letters, numbers and underscores".into(),
                ));
            }
            if focuses.iter().any(|f| f == name) {
                return Ok(Validation::Invalid(format!("{name} already exists").into()));
            }
            Ok(Validation::Valid)
        })
        .prompt());
    if let Some(prob) = name_problem(&data.config, &focus) {
        return Err(Failure(prob));
    }

    let guess = data.game.equipment_of(&unit);
    let mut equipment_choices = Vec::new();
    if let Some(ref g) = guess {
        if data.game.equipment.contains_key(g) {
            equipment_choices.push(choice(g.clone(), "suggested", g));
        }
    }
    let mut others: Vec<String> = data
        .game
        .equipment
        .iter()
        .filter(|(name, block)| {
            guess.as_deref() != Some(name.as_str()) && block.get("archetype").is_none()
        })
        .map(|(name, _)| name.clone())
        .collect();
    others.sort();
    for name in others {
        equipment_choices.push(choice(name.clone(), "", &name));
    }
    let equipment = ask!(pick(
        "Which equipment does it need most?",
        equipment_choices
    ));

    let icon = ask!(Text::new("Icon number:")
        .with_default("3")
        .with_validator(|v: &str| {
            if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                Ok(Validation::Valid)
            } else {
                Ok(Validation::Invalid("enter a number".into()))
            }
        })
        .prompt());

    println!("\nThis adds {focus}: {unit}, using {equipment}.");
    let confirmed = ask!(Confirm::new("Write the files?").with_default(true).prompt());
    if confirmed {
        println!();
        add_army(&focus, &unit, Some(&equipment), &icon)?;
        println!();
    }
    Ok(false)
}

#[derive(Clone, Copy)]
enum MenuAction {
    Explain,
    Nation,
    Template,
    Save,
    Test,
    Timeline,
    Decisions,
    Add,
    Check,
    Generate,
    Exit,
}

pub fn menu() {
    let items: &[(&str, MenuAction)] = &[
        (
            "Explain why the AI will or will not build something",
            MenuAction::Explain,
        ),
        (
            "See what a nation wants to build, and what it can",
            MenuAction::Nation,
        ),
        (
            "Find the divisions closest to an AI template",
            MenuAction::Template,
        ),
        (
            "Compare a save with what the AI should be doing",
            MenuAction::Save,
        ),
        ("Run a test game", MenuAction::Test),
        ("See how a test changed over time", MenuAction::Timeline),
        (
            "See why nations stopped growing in a test",
            MenuAction::Decisions,
        ),
        ("Add an army type", MenuAction::Add),
        ("Check for mistakes", MenuAction::Check),
        ("Write the generated files", MenuAction::Generate),
        ("Exit", MenuAction::Exit),
    ];

    loop {
        let choices: Vec<Choice<MenuAction>> = items
            .iter()
            .map(|&(label, act)| Choice {
                value: act,
                label: label.to_string(),
            })
            .collect();

        let picked = Select::new("What do you want to do?", choices)
            .with_page_size(PAGE_SIZE)
            .prompt();

        let action = match picked {
            Ok(c) => c.value,
            Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => return,
            Err(e) => {
                println!("error: {e}");
                return;
            }
        };

        let result: Result<bool> = match action {
            MenuAction::Exit => return,
            MenuAction::Explain => explain_menu(),
            MenuAction::Nation => nation_menu(),
            MenuAction::Template => template_menu(),
            MenuAction::Save => save_menu(),
            MenuAction::Test => test_menu(),
            MenuAction::Timeline => timeline_menu(),
            MenuAction::Decisions => decisions_menu(),
            MenuAction::Add => add_menu(),
            MenuAction::Check => check().map(|_| false),
            MenuAction::Generate => generate().map(|changed| {
                if !changed {
                    println!("The generated files were already up to date");
                }
                false
            }),
        };

        match result {
            Ok(true) => return,
            Ok(false) => {}
            Err(Failure(msg)) => println!("error: {msg}"),
        }
        println!();
    }
}
