//! Adds a new army type: its config entry, template file and tokens.

use std::sync::OnceLock;

use regex::Regex;

use crate::config::{Army, Config};
use crate::conflicts::Conflicts;
use crate::explain::explain;
use crate::files::{
    base_name, config_path, exists, read, relative, template_root, tokens_path, write,
};
use crate::game::Game;
use crate::generate::generate;
use crate::pdx::{block_end, parse_text, Failure, Result};

fn name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9_]*$").unwrap())
}

fn config_entry(
    focus: &str,
    unit: &str,
    equipment: &str,
    techs: &[String],
    research: &[String],
) -> String {
    let has = |indent: &str| -> String {
        techs
            .iter()
            .map(|tech| format!("{indent}has_tech = {tech}\n"))
            .collect()
    };
    let requirement = if techs.len() > 1 {
        format!("\t\t\tOR = {{\n{}\t\t\t}}\n", has("\t\t\t\t"))
    } else {
        has("\t\t\t")
    };
    let research_block = if !research.is_empty() {
        let lines: String = research
            .iter()
            .map(|tech| format!("\t\t\t{tech}\n"))
            .collect();
        format!("\t\tresearch = {{\n{lines}\t\t}}\n")
    } else {
        String::new()
    };

    format!(
        "\t{focus} = {{
\t\tunit = {unit}
\t\tequipment = {equipment}
\t\ttemplates = conversion_{focus}_templates
\t\tavailable = {{
{requirement}\t\t\tnum_of_military_factories > 10
\t\t\tai_relies_on_infantry = yes
\t\t\tai_is_mutant_or_ghoul_civilization = no
\t\t\tai_has_unique_army = no
\t\t\tNOT = {{ has_country_flag = ai_start_creatures }}
\t\t}}
\t\tscore = {{
\t\t\tbase = 50
\t\t}}
\t\tfactories = 2
{research_block}\t\tconversion = {{
\t\t\tsuffix = to_{focus}
\t\t\treplace_with = {{
\t\t\t\tdefault = {focus}_converted_template
\t\t\t}}
\t\t}}
\t}}
"
    )
}

fn division_template(focus: &str, unit: &str, icon: &str) -> String {
    format!(
        "infantry_to_{focus}_templates = {{
\trole = infantry

\tblocked_for = {{
<%= unique_army_tags %>
\t}}

\tupgrade_prio = {{
\t\tfactor = 45
\t}}

<%= conversions %>

\t{focus}_converted_template = {{
\t\treinforce_prio = 2
\t\tcustom_icon = {icon}

\t\tenable = {{
\t\t\thas_country_flag = ai_army_focus_{focus}
\t\t\tai_army_can_convert = yes
\t\t}}

\t\tupgrade_prio = {{
\t\t\tfactor = 2

\t\t\tmodifier = {{
\t\t\t\tfactor = 2
\t\t\t\tai_converted_to_{focus} = yes
\t\t\t}}

\t\t\tmodifier = {{
\t\t\t\tfactor = 5
\t\t\t}}
\t\t}}

\t\tcan_upgrade_in_field = {{
\t\t\tai_ready_to_field_{focus} = yes
\t\t}}

\t\ttarget_template = {{
\t\t\tsupport = {{
\t\t\t\tanti_tank_company = 1
\t\t\t\tlogistics_company = 1
\t\t\t}}

\t\t\tregiments = {{
\t\t\t\t{unit} = 10
\t\t\t}}
\t\t}}
\t}}
}}
"
    )
}

/// The tokens file with the missing names added, or None when none are missing. Checked by
/// reading it back: the old tokens and the new ones, in order.
fn with_tokens(names: &[&str]) -> Result<Option<(String, Vec<String>)>> {
    let tok_file = tokens_path();
    let existing = read(&tok_file)?;
    let name = base_name(&tok_file);
    let known: Vec<String> = parse_text(&existing, &name, None)?
        .keys()
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for &n in names {
        if !known.iter().any(|k| k == n) && !missing.iter().any(|m| m == n) {
            missing.push(n.to_string());
        }
    }
    if missing.is_empty() {
        return Ok(None);
    }
    let text = format!("{}\n{}\n", existing.trim_end(), missing.join("\n"));
    let after: Vec<String> = parse_text(&text, &name, None)?
        .keys()
        .into_iter()
        .map(str::to_string)
        .collect();
    let wanted: Vec<String> = known.iter().chain(&missing).cloned().collect();
    if after != wanted {
        return Err(Failure(format!(
            "{name}: adding {} would not read back as written, so nothing was changed",
            missing.join(" and ")
        )));
    }
    Ok(Some((text, missing)))
}

/// The army config with `entry` added as the last army. Checked by reading it back: the same
/// armies as before, then the new one, which must read as an army.
fn with_army(config_text: &str, focus: &str, entry: &str) -> Result<String> {
    let name = base_name(&config_path());
    let armies_of = |text: &str| -> Result<Vec<String>> {
        Ok(parse_text(text, &name, None)?
            .get_block("armies")
            .nodes
            .iter()
            .map(|n| format!("{n:?}"))
            .collect())
    };
    let before = armies_of(config_text)?;
    let end = block_end(config_text, "armies")
        .ok_or_else(|| Failure(format!("{name} has no armies block to add to")))?;
    // the entry goes on its own lines just before the closing brace of armies.
    let head = config_text[..end].trim_end();
    let text = format!(
        "{head}\n{}{}",
        entry.trim_start_matches('\n'),
        &config_text[end..]
    );

    let parsed = parse_text(&text, &name, None)?;
    let after: Vec<String> = parsed
        .get_block("armies")
        .nodes
        .iter()
        .map(|n| format!("{n:?}"))
        .collect();
    let added = parsed.get_block("armies").nodes.last().cloned();
    let kept = after.len() == before.len() + 1 && after[..before.len()] == before[..];
    match added {
        Some(node) if kept && node.key == focus => {
            Army::from_node(&node)?;
            Ok(text)
        }
        _ => Err(Failure(format!(
            "{name}: adding {focus} would not read back as written, so nothing was changed"
        ))),
    }
}

/// Why a name can't be used, or None if it can.
pub fn name_problem(config: &Config, name: &str) -> Option<String> {
    if !name_re().is_match(name) {
        return Some("the name may only use lowercase letters, numbers and underscores".into());
    }
    if config.focuses().iter().any(|f| f == name) {
        Some(format!("{name} already exists"))
    } else {
        None
    }
}

/// Checks everything before writing, so a mistake leaves no half-made files.
pub fn add_army(focus: &str, unit: &str, chosen_equipment: Option<&str>, icon: &str) -> Result<()> {
    let config = Config::load()?;
    let game = Game::new(Conflicts::load(&config.focuses())?);
    let template_file = template_root()
        .join("common")
        .join("ai_templates")
        .join(format!("conversion_{focus}_templates.txt"));

    if let Some(problem) = name_problem(&config, focus) {
        return Err(Failure(problem));
    }
    if !game.units.contains_key(unit) {
        return Err(Failure(format!("{unit} is not a unit")));
    }
    if let Some(taken) = config.armies.iter().find(|a| a.unit == unit) {
        return Err(Failure(format!(
            "{unit} is already used by {}",
            taken.focus
        )));
    }
    let equipment = chosen_equipment
        .map(str::to_string)
        .or_else(|| game.equipment_of(unit))
        .unwrap_or_default();
    if !game.equipment.contains_key(&equipment) {
        return Err(Failure(format!(
            "{equipment} is not an equipment type, so choose one with --equipment"
        )));
    }
    if exists(&template_file) {
        return Err(Failure(format!(
            "{} already exists",
            base_name(&template_file)
        )));
    }
    let cfg_file = config_path();
    let config_text = read(&cfg_file)?;

    let techs = game.techs_for(unit).to_vec();
    let research: Vec<String> = game
        .techs_for_equipment(&equipment)
        .into_iter()
        .filter(|t| !techs.contains(t))
        .collect();

    // every file is made and read back before any is written, so a mistake changes nothing.
    let template_text = division_template(focus, unit, icon);
    parse_text(&template_text, &base_name(&template_file), None)?;
    let entry = config_entry(focus, unit, &equipment, &techs, &research);
    let new_config = with_army(&config_text, focus, &entry)?;
    let new_tokens = with_tokens(&[unit, &equipment])?;

    write(&template_file, &template_text)?;
    println!("wrote {}", relative(&template_file));
    write(&cfg_file, &new_config)?;
    println!("wrote {}", relative(&cfg_file));
    if let Some((text, missing)) = new_tokens {
        let tok_file = tokens_path();
        write(&tok_file, &text)?;
        println!("added {} to {}", missing.join(" and "), relative(&tok_file));
    }
    generate()?;

    println!(
        "\nThe division is in {}\nEverything else is under {focus} in {}\nRun the script again after changing either one.\n",
        relative(&template_file),
        relative(&cfg_file)
    );
    println!("{}", explain(Some(focus))?.join("\n"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "expected = {\n\tBOS = power_armour # { not a brace\n}\n\narmies = {\n\tfirst = {\n\t\tunit = a\n\t}\n} # \"}\"\n";

    #[test]
    fn finds_the_armies_brace_past_comments() {
        let end = block_end(CONFIG, "armies").unwrap();
        assert_eq!(&CONFIG[end..end + 1], "}");
        assert!(CONFIG[..end].ends_with("\t}\n"));
        assert_eq!(block_end(CONFIG, "missing"), None);
        assert_eq!(block_end("armies = {\n", "armies"), None);
    }

    #[test]
    fn reads_back_a_bad_entry_as_a_failure() {
        // a stray brace would close armies early
        assert!(with_army(CONFIG, "second", "\tsecond = {\n\t}\n}\n").is_err());
        // a different key than the army being added
        assert!(with_army(CONFIG, "second", "\tthird = {\n\t}\n").is_err());
    }

    #[test]
    fn adds_a_real_entry_to_the_real_config() {
        let text = read(&config_path()).unwrap();
        let entry = config_entry(
            "zz_test",
            "infantry",
            "infantry_equipment",
            &["t1".into()],
            &[],
        );
        let new = with_army(&text, "zz_test", &entry).unwrap();
        let armies = |t: &str| {
            parse_text(t, "test", None)
                .unwrap()
                .get_block("armies")
                .nodes
        };
        let (old, added) = (armies(&text), armies(&new));
        assert_eq!(added.len(), old.len() + 1);
        assert_eq!(added.last().unwrap().key, "zz_test");
        // only the armies block changed: what follows it is untouched
        let end = block_end(&text, "armies").unwrap();
        assert!(new.ends_with(&text[end..]));
    }
}
