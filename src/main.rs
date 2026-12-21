//! The commands. Each one calls a single function in `src/`.

mod access;
mod add;
mod autostart;
mod battle;
mod chain_gen;
mod chains;
mod check;
mod compare;
mod config;
mod conflicts;
mod construction;
mod cost;
mod decisions;
mod defines;
mod depletion;
mod economy;
mod encounters;
mod explain;
mod field;
mod files;
mod focus_history;
mod fronts;
mod game;
mod generate;
mod learning;
mod logic;
mod match_div;
mod matchups;
mod menu;
mod nation;
mod operations;
mod outlook;
mod overperformance;
mod pdx;
mod progress;
mod publish;
mod ratings;
mod report;
mod roles;
mod run;
mod sat;
mod save;
mod simulate;
mod solve_cache;
mod stats;
mod unlocks;
mod validation;
mod version;
mod width;
mod xp;

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::add::add_army;
use crate::check::check;
use crate::config::Config;
use crate::conflicts::Conflicts;
use crate::decisions::read_decisions;
use crate::explain::explain;
use crate::generate::generate;
use crate::menu::menu;
use crate::nation::nation;
use crate::pdx::{Failure, Result};
use crate::report::{read_saves, read_timeline};
use crate::run::{pick_runs, run_tests, runs_in, TestOptions};

#[derive(Parser)]
#[command(
    name = "hoi4-ai-lab",
    about = "Generates and checks the AI division templates"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// choose what to do from a menu (default)
    Menu,

    /// write the generated files
    Generate,

    /// report mistakes without changing anything
    Check,

    /// show why the AI will or will not build something
    Explain {
        /// battalion, army type or template; leave out for an overview
        name: Option<String>,
    },

    /// show what a nation wants to build, and what it can
    Nation {
        /// nation tag
        tag: String,
    },

    /// show the divisions in the mod closest to an AI template
    Match {
        /// AI template
        name: String,
    },

    /// generate and check the template chains in templates/config/ai_chains.txt
    Chains {
        /// a chain, or the group it makes; all chains if left out
        name: Option<String>,
        /// write what it makes to scripts/hoi4-ai-lab/preview
        #[arg(long)]
        preview: bool,
        /// with every chain in place, match the divisions nations start with or get from focuses,
        /// events and decisions against the templates they could aim for
        #[arg(long)]
        fit: bool,
    },

    /// replay where a nation's template XP went in a test run, then project its next template changes
    Simulate {
        /// a save, a test run's folder, or a test's folder (its first run is used)
        path: PathBuf,
        /// nation tag
        nation: String,
        /// how many template changes to project from the last save
        #[arg(long, default_value_t = 8)]
        changes: usize,
    },

    /// fight battles between two templates, and show what each side loses in equipment IC
    Battle {
        /// the attacker: an AI template, a template in --save, or units such as infantry:9,artillery:3
        attacker: String,
        /// the defender, the same way
        defender: String,
        /// how many attacking divisions
        #[arg(long, default_value_t = 1)]
        attackers: usize,
        /// how many defending divisions
        #[arg(long, default_value_t = 1)]
        defenders: usize,
        /// terrain from common/terrain
        #[arg(long, default_value = "plains")]
        terrain: String,
        /// directions attacked from
        #[arg(long, default_value_t = 1)]
        directions: usize,
        /// battles to average over
        #[arg(long, default_value_t = 1000)]
        runs: usize,
        /// nation whose techs and doctrines to use: from --save, or what it starts with
        #[arg(long)]
        tag: Option<String>,
        /// the defender's nation, if not --tag
        #[arg(long)]
        defender_tag: Option<String>,
        /// a save to read techs and templates from
        #[arg(long)]
        save: Option<PathBuf>,
    },

    /// side unit types that can get line battalions before the main infantry does
    Ahead {
        /// only this nation
        nation: Option<String>,
    },

    /// show the replace_with chains of a template group: whether each step can happen, and its XP cost
    Chain {
        /// template group, or an AI template in it
        name: String,
    },

    /// compare saves with what the files say the AI should do
    Save {
        /// saves, or the folder of a test to use the last save of each run; all are put together
        #[arg(required = true, num_args = 1..)]
        files: Vec<PathBuf>,

        /// show one nation instead of all of them
        #[arg(long = "nation")]
        nation: Option<String>,

        /// with a test folder, which runs to use, such as 1-3,5
        #[arg(long = "runs")]
        runs: Option<String>,
    },

    /// simulate the deployed templates of two countries in both directions
    Matchups {
        save: PathBuf,
        left: String,
        right: String,
        #[arg(long, default_value = "plains")]
        terrain: String,
        #[arg(long, default_value_t = 32)]
        runs: usize,
    },

    /// Fit and evaluate province loss forecasts
    Model {
        #[command(subcommand)]
        command: learning::ModelCommand,
        #[arg(long, value_enum, global = true, default_value = "province")]
        target: learning::Target,
    },

    /// Cache observations from observer campaigns
    Dataset {
        #[command(subcommand)]
        command: learning::DatasetCommand,
    },

    /// test frontline coverage against the following monthly save
    Fronts {
        #[arg(required = true, num_args = 1..)]
        batches: Vec<PathBuf>,
        #[arg(long)]
        tag: Option<String>,
    },

    /// Audit production and compare construction sequences for a selected tag
    Economy(economy::Options),

    /// Validate monthly non-combat equipment depletion across runs and versions
    Depletion {
        #[arg(required=true,num_args=1..)]
        batches: Vec<PathBuf>,
        #[arg(long, conflicts_with = "evaluate")]
        freeze: Option<PathBuf>,
        #[arg(long)]
        evaluate: Option<PathBuf>,
    },

    /// measure prewar predictions against casualty exchanges and surrender dates
    ValidateScores {
        #[arg(required = true, num_args = 1..)]
        batches: Vec<PathBuf>,

        /// also write the overperformance results to this page, to open in a browser
        #[arg(long = "charts")]
        charts: Option<PathBuf>,

        /// also write the page on how the expected results are built and checked
        #[arg(long = "forecasting")]
        forecasting: Option<PathBuf>,
    },

    /// compare two test batches or individual run folders by calendar month
    Compare {
        baseline: PathBuf,
        candidate: PathBuf,
        #[arg(long, alias = "nation")]
        tag: Option<String>,
        #[arg(long)]
        year: Option<u32>,
    },

    /// show how a test changed from one save to the next, averaged over its runs
    Timeline {
        /// the folder of a test, in owb_ai_tests
        folder: PathBuf,

        /// show one nation instead of all of them
        #[arg(long = "nation")]
        nation: Option<String>,

        /// which runs to use, such as 1-3,5
        #[arg(long = "runs")]
        runs: Option<String>,
    },

    /// where each nation got to in the template chains during a test: steps fielded, side chains
    /// ahead of infantry, steps that went back, and the monthly budget inputs
    Progress {
        /// the folder of a test, in owb_ai_tests
        folder: PathBuf,

        /// show one nation save by save
        #[arg(long = "nation")]
        nation: Option<String>,

        /// which runs to use, such as 1-3,5
        #[arg(long = "runs")]
        runs: Option<String>,
    },

    /// put the report pages on the branch publish.txt names, such as gh-pages for GitHub Pages
    Publish {
        /// get the pages ready in target/publish without pushing them
        #[arg(long = "no-push")]
        no_push: bool,
    },

    /// compress the saves of a test from before saves were kept compressed, and remove the
    /// game's own uncompressed saves, keeping a compressed copy of the last if it is newer
    Compress {
        /// the folder of a test, in owb_ai_tests
        folder: PathBuf,
    },

    /// which templates each nation trains for each role in a test, and whether it had one that
    /// matches the role better
    Roles {
        /// the folder of a test, in owb_ai_tests
        folder: PathBuf,

        /// show one nation's orders save by save
        #[arg(long = "nation")]
        nation: Option<String>,

        /// which runs to use, such as 1-3,5
        #[arg(long = "runs")]
        runs: Option<String>,
    },

    /// read the AI's monthly state from a test's game logs, to see why nations stopped growing
    Decisions {
        /// the folder of a test, in owb_ai_tests
        folder: PathBuf,

        /// show one nation month by month instead of every stalled one
        #[arg(long = "nation")]
        nation: Option<String>,

        /// which runs to use, such as 1-3,5
        #[arg(long = "runs")]
        runs: Option<String>,
    },

    /// run test games, then compare their last saves with the files
    Test {
        /// nation to start as, the AI plays it too
        tag: String,

        /// year to stop at, such as 2280
        #[arg(long = "until", required = true)]
        until: String,

        /// how many times to play it, one after another
        #[arg(long = "runs", default_value = "1")]
        runs: String,

        /// how often to keep a save
        #[arg(long = "every", default_value = "12")]
        every: String,

        /// where hoi4.exe is, if the script cannot find it
        #[arg(long = "game")]
        game: Option<String>,

        /// set up the test folder without starting the game
        #[arg(long = "dry")]
        dry: bool,
    },

    /// add an army type
    New {
        /// name of the army type, such as skaters
        name: String,

        /// main battalion
        #[arg(long = "unit", required = true)]
        unit: String,

        /// equipment the battalion uses, if the script picks the wrong one
        #[arg(long = "equipment")]
        equipment: Option<String>,

        /// custom_icon of the new template
        #[arg(long = "icon", default_value = "3")]
        icon: String,
    },
}

fn run_cli(cli: Cli) -> Result<ExitCode> {
    match cli.command.unwrap_or(Commands::Menu) {
        Commands::Menu => {
            menu();
            Ok(ExitCode::SUCCESS)
        }
        Commands::Generate => {
            generate()?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Check => {
            let ok = check()?;
            Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Commands::Explain { name } => {
            println!("{}", explain(name.as_deref())?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Nation { tag } => {
            println!("{}", nation(&tag)?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Battle {
            attacker,
            defender,
            attackers,
            defenders,
            terrain,
            directions,
            runs,
            tag,
            defender_tag,
            save,
        } => {
            let request = battle::Request {
                attacker,
                defender,
                attackers,
                defenders,
                terrain,
                directions,
                runs,
                tag,
                defender_tag,
                save,
            };
            println!("{}", battle::report(&request)?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Simulate {
            path,
            nation,
            changes,
        } => {
            println!(
                "{}",
                simulate::simulate(&path, &nation, changes)?.join("\n")
            );
            Ok(ExitCode::SUCCESS)
        }
        Commands::Chains { name, preview, fit } => {
            let (lines, ok) = if fit {
                chain_gen::fit()?
            } else {
                chain_gen::show(name.as_deref(), preview)?
            };
            println!("{}", lines.join("\n"));
            Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Commands::Ahead { nation } => {
            let config = Config::load()?;
            let mut conflicts = Conflicts::load(&config.focuses())?;
            println!(
                "{}",
                chains::ahead_of_mainline(&mut conflicts, nation.as_deref()).join("\n")
            );
            Ok(ExitCode::SUCCESS)
        }
        Commands::Chain { name } => {
            let config = Config::load()?;
            let conflicts = Conflicts::load(&config.focuses())?;
            println!("{}", chains::describe_chains(&conflicts, &name)?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Match { name } => {
            let config = Config::load()?;
            let mut conflicts = Conflicts::load(&config.focuses())?;
            println!("{}", conflicts.match_template(&name)?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Save {
            files,
            nation: tag,
            runs,
        } => {
            let mut saves = Vec::new();
            for file in files {
                let meta =
                    fs::metadata(&file).map_err(|e| Failure(format!("{}: {e}", file.display())))?;
                if !meta.is_dir() {
                    saves.push(file);
                    continue;
                }
                for r in pick_runs(runs_in(&file), runs.as_deref())? {
                    if let Some(last) = r.saves.last() {
                        saves.push(last.clone());
                    }
                }
            }
            println!("{}", read_saves(&saves, tag.as_deref())?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Matchups {
            save,
            left,
            right,
            terrain,
            runs,
        } => {
            matchups::matrix(
                &save,
                &left.to_ascii_uppercase(),
                &right.to_ascii_uppercase(),
                &terrain,
                runs,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Model { command, target } => {
            command.run(target)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Dataset { command } => {
            command.run()?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Fronts { batches, tag } => {
            fronts::report(&batches, tag.map(|t| t.to_ascii_uppercase()).as_deref())?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Economy(options) => {
            options.run()?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Depletion {
            batches,
            freeze,
            evaluate,
        } => {
            depletion::run(&batches, freeze, evaluate)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::ValidateScores {
            batches,
            charts,
            forecasting,
        } => {
            validation::validate(&batches, charts.as_deref(), forecasting.as_deref())?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Compare {
            baseline,
            candidate,
            tag,
            year,
        } => {
            compare::compare(&baseline, &candidate, tag.as_deref(), year)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Timeline {
            folder,
            nation: tag,
            runs,
        } => {
            let picked = pick_runs(runs_in(&folder), runs.as_deref())?;
            println!("{}", read_timeline(&picked, tag.as_deref())?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Progress {
            folder,
            nation: tag,
            runs,
        } => {
            let picked = pick_runs(runs_in(&folder), runs.as_deref())?;
            println!(
                "{}",
                progress::progress(&picked, tag.as_deref())?.join("\n")
            );
            Ok(ExitCode::SUCCESS)
        }
        Commands::Publish { no_push } => {
            publish::publish(!no_push)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Compress { folder } => {
            println!("{}", save::compress_saves(&runs_in(&folder))?.join("\n"));
            for run in run::run_folders(&folder) {
                if let Some(kept) = run::finish_saves(&run) {
                    println!("Kept the game's last save as {}", kept.display());
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Roles {
            folder,
            nation: tag,
            runs,
        } => {
            let picked = pick_runs(runs_in(&folder), runs.as_deref())?;
            println!("{}", roles::roles(&picked, tag.as_deref())?.join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Decisions {
            folder,
            nation: tag,
            runs,
        } => {
            let picked = pick_runs(runs_in(&folder), runs.as_deref())?;
            println!("{}", read_decisions(&picked, tag.as_deref()).join("\n"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Test {
            tag,
            until,
            runs,
            every,
            game,
            dry,
        } => {
            let saves = run_tests(&TestOptions {
                tag,
                until,
                runs,
                every,
                game,
                dry,
            })?;
            if !saves.is_empty() {
                println!("{}", read_saves(&saves, None)?.join("\n"));
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::New {
            name,
            unit,
            equipment,
            icon,
        } => {
            add_army(&name, &unit, equipment.as_deref(), &icon)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = run_cli(cli);
    solve_cache::save();
    match result {
        Ok(code) => code,
        Err(Failure(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}
