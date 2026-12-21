//! Reports mistakes. Errors are definitely wrong, warnings are worth a look.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use indexmap::{IndexMap, IndexSet};
use regex::Regex;

use crate::access::Access;
use crate::config::{Army, Config};
use crate::conflicts::{percent, Conflicts};
use crate::files::{base_name, config_path, focus_effects_path, in_mod, list_files, tokens_path};
use crate::game::Game;
use crate::generate::{current_text, generated_files};
use crate::logic::and;
use crate::outlook::Outlook;
use crate::pdx::{is_template, parse, Block, Node, Result};
use crate::unlocks::Unlocks;

/// The score an army type needs to be picked.
const PICK_SCORE: f64 = 20.0;

fn call_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(ai_\w+)\s*=\s*(?:yes|no)\b").unwrap())
}

fn is_call(node: &Node) -> bool {
    node.key.starts_with("ai_") && matches!(node.as_text(), Some("yes" | "no"))
}

fn parse_folder(folder: &str) -> Result<Vec<(String, Block)>> {
    let mut out = Vec::new();
    for file in list_files(&in_mod(&["common", folder])) {
        out.push((base_name(&file), parse(&file, None)?));
    }
    Ok(out)
}

/// Generated files that were edited by hand or are out of date.
fn check_generated(config: &Config) -> Result<Vec<String>> {
    let mut errors = Vec::new();
    for (file, text) in generated_files(config)? {
        if current_text(&file) != text {
            errors.push(format!(
                "{} does not match its template: run the script, and make edits under templates/",
                base_name(&file)
            ));
        }
    }
    Ok(errors)
}

fn check_templates(groups: &[(String, Node)], units: &HashSet<String>) -> Vec<String> {
    let mut errors = Vec::new();
    let support_limit = crate::defines::Defines::get().max_support();
    let max_battalions = crate::defines::Defines::get().max_battalions();
    let max_columns = crate::defines::Defines::get().num("NMilitary.MAX_DIVISION_BRIGADE_WIDTH");
    let widths = crate::width::Widths::get();

    for (file, group) in groups {
        let Some(group_block) = group.as_block() else {
            continue;
        };
        let templates: Vec<&Node> = group_block
            .nodes
            .iter()
            .filter(|n| is_template(n))
            .collect();
        let names: Vec<&str> = templates.iter().map(|n| n.key.as_str()).collect();
        let mut seen = HashSet::new();
        let mut repeated = BTreeSet::new();
        for &name in &names {
            if !seen.insert(name) {
                repeated.insert(name);
            }
        }
        for name in repeated {
            errors.push(format!("{file}: {name} is defined twice"));
        }

        for tpl in templates {
            let Some(value) = tpl.as_block() else {
                continue;
            };
            let key = &tpl.key;
            if let Some(target) = value.get("replace_with") {
                if !names.contains(&target) {
                    errors.push(format!(
                        "{file}: {key} converts to {target}, which is not in {}",
                        group.key
                    ));
                }
            }
            let tt = value.get_block("target_template");
            // the game rejects these when it loads the file.
            if tt
                .get_block_ref("support")
                .is_some_and(|b| b.nodes.is_empty())
            {
                errors.push(format!(
                    "{file}: {key} has an empty support block, which the game can't read. Leave it out"
                ));
            }
            let battalions: f64 = tt
                .get_block("regiments")
                .nodes
                .iter()
                .filter_map(|n| n.as_text().and_then(|v| v.parse::<f64>().ok()))
                .sum();
            let regiments = crate::chain_gen::counts(&tt.get_block("regiments"));
            let columns = widths.columns(&regiments);
            if columns > max_columns {
                errors.push(format!(
                    "{file}: {key} needs {columns} columns ({}), but a division has {max_columns}: a column can only hold {} battalions of one group",
                    widths.by_group(&regiments),
                    crate::defines::Defines::get().num("NMilitary.MAX_DIVISION_BRIGADE_HEIGHT")
                ));
            }
            if battalions == 0.0 {
                errors.push(format!("{file}: {key} has no battalions"));
            } else if battalions > max_battalions {
                errors.push(format!(
                    "{file}: {key} has {battalions} battalions, but a division can only have {max_battalions} (MAX_DIVISION_BRIGADE_WIDTH by MAX_DIVISION_BRIGADE_HEIGHT)"
                ));
            }
            for part in ["support", "regiments"] {
                for unit in tt.get_block(part).keys() {
                    if !units.contains(unit) {
                        errors.push(format!("{file}: {key} uses {unit}, which is not a unit"));
                    }
                }
                for node in &tt.get_block(part).nodes {
                    let count = node.as_text().unwrap_or("");
                    if count.parse::<f64>().is_err() {
                        errors.push(format!(
                            "{file}: {key} has {} = {count}, which is not a number",
                            node.key
                        ));
                    }
                }
            }
            let mut companies = 0.0;
            for company in &tt.get_block("support").nodes {
                companies += company
                    .as_text()
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(0.0);
            }
            if companies > support_limit {
                errors.push(format!(
                    "{file}: {key} has {companies} support companies, but a division can only have {support_limit}"
                ));
            }
        }
    }
    errors
}

/// Nations with their own army must be blocked from the shared infantry groups.
fn check_blocked_nations(groups: &[(String, Node)], unique_tags: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    for (file, group) in groups {
        let Some(gb) = group.as_block() else { continue };
        if gb.get("role") != Some("infantry") || gb.get_value("available_for").is_some() {
            continue;
        }
        let blocked = gb.get_block("blocked_for");
        let blocked_keys = blocked.keys();
        let missing: Vec<&str> = unique_tags
            .iter()
            .map(String::as_str)
            .filter(|tag| !blocked_keys.contains(tag))
            .collect();
        if !missing.is_empty() {
            errors.push(format!(
                "{file}: {} is not blocked for {}, which ai_has_unique_army lists",
                group.key,
                missing.join(" ")
            ));
        }
    }
    errors
}

struct TriggerReport {
    errors: Vec<String>,
    warnings: Vec<String>,
    defined: HashSet<String>,
}

/// Triggers that are missing, defined twice or never used.
fn check_triggers(
    triggers: &[(String, Block)],
    effects: &[(String, Block)],
    callers: &[(String, Block)],
) -> TriggerReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut homes: IndexMap<String, String> = IndexMap::new();

    for (file, block) in triggers {
        for name in block.keys() {
            if !name.starts_with("ai_") {
                continue;
            }
            if let Some(prev) = homes.get(name) {
                errors.push(format!("{file}: {name} is already defined in {prev}"));
            }
            homes.insert(name.to_string(), file.clone());
            if file == "ai_triggers.txt" {
                errors.push(format!(
                    "{file}: move {name} to the ai_*_triggers.txt file for its topic"
                ));
            }
        }
    }

    let mut used: IndexMap<String, String> = IndexMap::new();
    for (file, block) in callers {
        for node in block.walk() {
            if is_call(node) && !used.contains_key(&node.key) {
                used.insert(node.key.clone(), file.clone());
            }
        }
    }

    let mut effect_names = HashSet::new();
    for (_, block) in effects {
        for name in block.keys() {
            effect_names.insert(name.to_string());
        }
    }

    let mut used_names: Vec<&String> = used.keys().collect();
    used_names.sort();
    for name in used_names {
        if !homes.contains_key(name) && !effect_names.contains(name) {
            errors.push(format!("{}: {name} does not exist", used[name]));
        }
    }

    let mut called = HashSet::new();
    let re = call_re();
    for file in crate::files::mod_texts().iter() {
        for cap in re.captures_iter(&file.text) {
            called.insert(cap[1].to_string());
        }
    }
    for (name, file) in &homes {
        if !called.contains(name) {
            warnings.push(format!("{file}: {name} is never used"));
        }
    }

    let defined = homes.into_keys().collect();
    TriggerReport {
        errors,
        warnings,
        defined,
    }
}

/// Everything outside the generated files that an army type needs.
fn check_armies(
    armies: &[Army],
    defined: &HashSet<String>,
    strategies: &[(String, Block)],
    units: &HashSet<String>,
) -> Result<Vec<String>> {
    let mut errors = Vec::new();
    let focus_effects = parse(&focus_effects_path(), None)?;
    let scored: HashSet<String> = focus_effects
        .walk()
        .into_iter()
        .map(|n| n.key.clone())
        .collect();
    let tokens_block = parse(&tokens_path(), None)?;
    let tokens: HashSet<String> = tokens_block
        .keys()
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut flags = HashSet::new();
    for (_, block) in strategies {
        for node in block.walk() {
            if node.key == "has_country_flag" {
                if let Some(v) = node.as_text() {
                    flags.insert(v.to_string());
                }
            }
        }
    }

    let fe_name = base_name(&focus_effects_path());
    for army in armies {
        let rule = format!("ai_can_focus_{}", army.focus);
        let mut report = |msg: String| errors.push(format!("{}: {msg}", army.focus));
        for name in [&army.unit, &army.equipment] {
            if !tokens.contains(name) {
                report(format!(
                    "add {name} to synchronized_dynamic_tokens/tokens.txt"
                ));
            }
        }
        if !defined.contains(&rule) {
            report(format!(
                "write {rule} in scripted_triggers/ai_army_type_triggers.txt"
            ));
        }
        if army.available.is_none() && !scored.contains(&rule) {
            report(format!(
                "score it in ai_update_army_focus in scripted_effects/{fe_name}"
            ));
        }
        if !flags.contains(&format!("ai_army_focus_{}", army.focus)) {
            report("add production and research strategies in ai_strategy/army_focus.txt".into());
        }
        if !units.contains(&army.unit) {
            report(format!("{} is not a unit", army.unit));
        }
    }
    Ok(errors)
}

/// Chains that convert: army types that don't exist or don't convert, chain templates less than
/// 50% like the converting template they hand over through, and handover keys nothing uses.
fn check_conversions(config: &Config) -> Result<(Vec<String>, Vec<String>)> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let file = base_name(&config_path());
    let chains = crate::chain_gen::load()?;
    for army in config.converting() {
        if !army.conversions.is_empty() && !chains.iter().any(|c| c.converts.contains(&army.focus))
        {
            warnings.push(format!(
                "{} has a conversion, but no chain converts into it, so nothing does: add it to converts in ai_chains.txt",
                army.focus
            ));
        }
    }
    for chain in chains {
        if chain.converts.is_empty() {
            continue;
        }
        let made = crate::chain_gen::expand(&chain);
        for focus in &chain.converts {
            let Some(army) = config.converting().find(|a| &a.focus == focus) else {
                errors.push(format!(
                    "{}: converts into {focus}, which is not an army type in {file}",
                    chain.name
                ));
                continue;
            };
            if army.conversions.is_empty() {
                errors.push(format!(
                    "{}: converts into {focus}, which has no conversion in {file}",
                    chain.name
                ));
            }
            for conversion in &army.conversions {
                let suffix = conversion.get("suffix").unwrap_or("");
                let converting = crate::chain_gen::converting(&chain, &made, conversion);
                for c in &converting {
                    let weak: Vec<String> = c
                        .members
                        .iter()
                        .filter(|(_, score)| *score < 0.5)
                        .map(|(name, score)| format!("{name} ({})", percent(*score)))
                        .collect();
                    if !weak.is_empty() {
                        warnings.push(format!(
                            "{}_{}_{suffix} copies {}, but these are less than 50% like it, so they never hand over: {}",
                            chain.name,
                            c.key,
                            c.from,
                            weak.join(", ")
                        ));
                    }
                }
                for key in conversion.get_block("replace_with").keys() {
                    if !converting.iter().any(|c| c.key == key)
                        && converting.iter().all(|c| {
                            conversion.get_block("replace_with").get(key)
                                != Some(c.replace_with.as_str())
                        })
                    {
                        warnings.push(format!(
                            "{file}: {focus} {suffix}: no {} template uses replace_with key {key}",
                            chain.name
                        ));
                    }
                }
            }
        }
    }
    Ok((errors, warnings))
}

/// Files with divisions in them that have a missing or extra brace.
fn check_braces(conflicts: &mut Conflicts) -> Vec<String> {
    let divisions = conflicts.existing_divisions();
    if divisions.is_empty() {
        return Vec::new();
    }
    let unique: IndexSet<String> = conflicts.broken_files.iter().cloned().collect();
    unique.into_iter().collect()
}

/// Nations in the config's expected list whose army type can't win the monthly pick.
fn check_expected_armies(config: &Config, access: &mut Access) -> Result<Vec<String>> {
    let mut errors = Vec::new();
    for (tag, focus) in &config.expected {
        if !access.game.start.contains_key(tag) {
            errors.push(format!(
                "{tag} is expected to pick {focus}, but it doesn't own land at the start"
            ));
            continue;
        }
        let outlook = Outlook::build(access, &config.armies, tag)?;
        let scores = outlook.army_scores();
        let Some(own) = scores.iter().find(|s| &s.focus == focus) else {
            errors.push(format!(
                "{tag} is expected to pick {focus}, but it can never score for it"
            ));
            continue;
        };
        if own.high < PICK_SCORE {
            errors.push(format!(
                "{tag} is expected to pick {focus}, but it scores at most {}, under {PICK_SCORE}",
                own.high
            ));
            continue;
        }
        for other in scores {
            if &other.focus != focus && other.low > own.high {
                errors.push(format!(
                    "{tag} is expected to pick {focus}, but {} always scores higher",
                    other.focus
                ));
            }
        }
    }

    for (tag, units) in &config.expected_units {
        if !access.game.start.contains_key(tag) {
            errors.push(format!(
                "{tag} is expected to field {}, but it doesn't own land at the start",
                units.join(" and ")
            ));
            continue;
        }
        let candidates = access.game.conflicts.targets_for(Some(tag));
        for unit in units {
            let mut reachable = false;
            for &tid in &candidates {
                let has_unit = access.game.conflicts.target(tid).units().contains_key(unit);
                let allows = access.game.conflicts.groups[tid.0].allows(tag);
                if has_unit && allows && access.can_aim_for(tid, tag) {
                    reachable = true;
                }
            }
            if !reachable {
                errors.push(format!(
                    "{tag} is expected to field {unit}, but it can't aim for any template with it"
                ));
            }
        }
    }
    Ok(errors)
}

/// Templates with units some nations can never get.
fn check_tech_access(access: &mut Access) -> Vec<String> {
    let mut warnings = Vec::new();
    for item in access.never_built() {
        let example = item.targets.iter().next().map(String::as_str).unwrap_or("");
        let templates = if item.targets.len() == 1 {
            format!("{example} uses")
        } else {
            format!("{} templates, such as {example}, use", item.targets.len())
        };
        let nations = format!(
            "{} {}",
            item.tags.len(),
            if item.tags.len() == 1 {
                "nation"
            } else {
                "nations"
            }
        );
        let first_five: Vec<&str> = item.tags.iter().take(5).map(String::as_str).collect();
        let ellipsis = if item.tags.len() > 5 { " ..." } else { "" };
        let some = format!("{}{ellipsis}", first_five.join(" "));
        let unit_list = item.units.join(" and ");
        warnings.push(format!(
            "{}: {templates} {unit_list}, which {nations} can aim for but never get: {some}",
            item.file
        ));
    }
    warnings
}

/// Targets that can be switched on while a unit in them is still locked. The AI can't add that
/// unit, so the template never matches: it builds the rest, then every design update for
/// the group fails, which cuts the group's pick weight for up to `DIVISION_DESIGN_MAX_FAILED_DAYS`.
/// A unit every nation the group allows starts able to build is left out: the solver doesn't
/// know each nation's starting techs. Only nations that own a state at the start count, as
/// the others get their techs from whoever releases them.
fn check_locked_units(
    conflicts: &mut Conflicts,
    unlocks: &Unlocks,
    starting: &[(String, Vec<String>)],
) -> Vec<String> {
    let mut warnings = Vec::new();
    for gi in 0..conflicts.groups.len() {
        for ti in 0..conflicts.groups[gi].targets.len() {
            let group = &conflicts.groups[gi];
            let target = &group.targets[ti];
            let units: Vec<String> = target.units().keys().cloned().collect();
            let (file, group_name, target_name) =
                (group.file.clone(), group.name.clone(), target.name.clone());
            let on = and(vec![group.nations.clone(), target.enable.clone()]);
            let allowed: Vec<&[String]> = starting
                .iter()
                .filter(|(tag, _)| group.allows(tag))
                .map(|(_, techs)| techs.as_slice())
                .collect();

            let mut locked = Vec::new();
            for unit in units {
                if unlocks.can_lack(&unit, &on, &allowed, &mut conflicts.logic) {
                    locked.push(format!("{unit} ({})", unlocks.techs_of(&unit).join(" or ")));
                }
            }
            if !locked.is_empty() {
                warnings.push(format!(
                    "{file}: {group_name}'s {target_name} can be switched on before the nation can build {}, so the AI can never finish it and its design updates keep failing",
                    locked.join(", ")
                ));
            }
        }
    }
    warnings
}

/// Prints everything, and returns whether there were no errors.
/// Chain groups no starting nation's strategy asks for: their templates are never built.
/// Army types are left out, as they replace infantry instead of being asked for.
fn check_role_demand(game: &Game, config: &Config) -> Vec<String> {
    let Ok(chains) = crate::chain_gen::load() else {
        return Vec::new();
    };
    let army_files: HashSet<String> = config
        .armies
        .iter()
        .filter_map(|a| a.template_file())
        .map(|p| base_name(&p))
        .collect();
    let mut out = Vec::new();
    for chain in chains.iter().filter(|c| c.write) {
        let Some(group) = game.conflicts.groups.iter().find(|g| g.name == chain.group) else {
            continue;
        };
        if army_files.contains(&group.file) {
            continue;
        }
        let asked = game
            .start
            .keys()
            .any(|tag| group.allows(tag) && group.roles.iter().any(|r| game.asks_for(r, tag)));
        if !asked {
            out.push(format!(
                "chain {}: no starting nation's strategy asks for {}, so its templates are only built by nations that form later, if at all",
                chain.name,
                group.roles.iter().cloned().collect::<Vec<_>>().join(" or ")
            ));
        }
    }
    out
}

pub fn check() -> Result<bool> {
    let config = Config::load()?;
    let conflicts = Conflicts::load(&config.focuses())?;

    let mut units = HashSet::new();
    for (_, block) in parse_folder("units")? {
        for unit in block.get_block("sub_units").keys() {
            units.insert(unit.to_string());
        }
    }

    let mut groups: Vec<(String, Node)> = Vec::new();
    for (file, block) in parse_folder("ai_templates")? {
        for group in block.nodes {
            if group.is_block() {
                groups.push((file.clone(), group));
            }
        }
    }

    let strategies = parse_folder("ai_strategy")?;
    let triggers = parse_folder("scripted_triggers")?;
    let effects = parse_folder("scripted_effects")?;

    let mut callers = strategies.clone();
    for (file, group) in &groups {
        if let Some(b) = group.as_block() {
            callers.push((file.clone(), b.clone()));
        }
    }
    for (file, block) in &triggers {
        if file.starts_with("ai_") {
            callers.push((file.clone(), block.clone()));
        }
    }
    let fe_name = base_name(&focus_effects_path());
    for (file, block) in &effects {
        if file == &fe_name {
            callers.push((file.clone(), block.clone()));
        }
    }

    let trigger_report = check_triggers(&triggers, &effects, &callers);
    let mut access = Access::new(Game::new(conflicts));

    let mut errors = Vec::new();
    errors.extend(check_generated(&config)?);
    errors.extend(check_templates(&groups, &units));
    errors.extend(check_blocked_nations(&groups, &config.unique_tags));
    errors.extend(trigger_report.errors);
    errors.extend(check_armies(
        &config.armies,
        &trigger_report.defined,
        &strategies,
        &units,
    )?);
    errors.extend(access.game.conflicts.unused_templates());
    errors.extend(check_expected_armies(&config, &mut access)?);

    let mut warnings = Vec::new();
    warnings.extend(trigger_report.warnings);
    let (conversion_errors, conversion_warnings) = check_conversions(&config)?;
    errors.extend(conversion_errors);
    warnings.extend(conversion_warnings);
    warnings.extend(check_braces(&mut access.game.conflicts));
    warnings.extend(access.game.conflicts.shared_roles(None));
    warnings.extend(access.game.conflicts.sidelined_divisions());
    warnings.extend(access.game.conflicts.stuck_groups());
    warnings.extend(crate::chains::check_chains(&access.game.conflicts));
    warnings.extend(crate::chains::check_icons(&access.game.conflicts));
    warnings.extend(crate::chains::ahead_of_mainline(
        &mut access.game.conflicts,
        None,
    ));
    let (chain_errors, chain_warnings) =
        crate::chain_gen::check_written(&mut access.game.conflicts);
    errors.extend(chain_errors);
    warnings.extend(chain_warnings);
    warnings.extend(access.game.conflicts.sideline_targets());
    warnings.extend(check_tech_access(&mut access));
    let owners = Game::owners_at_start();
    let starting: Vec<(String, Vec<String>)> = crate::unlocks::starting_techs()
        .into_iter()
        .filter(|(tag, _)| owners.contains(tag))
        .map(|(tag, techs)| (tag, techs.into_iter().collect()))
        .collect();
    warnings.extend(check_locked_units(
        &mut access.game.conflicts,
        Unlocks::get(),
        &starting,
    ));
    warnings.extend(check_role_demand(&access.game, &config));
    if let Some(p) = &crate::defines::Defines::get().problem {
        warnings.push(format!(
            "the game's defines: {p}, so values the mod doesn't set are the game's as this tool last knew them"
        ));
    }

    // every starting and spawned division should match a template, or it's never upgraded.
    let fit = crate::chain_gen::fit_in(&mut access.game.conflicts);
    warnings.extend(fit.none.iter().map(|d| {
        format!("{d}: matches no template, so the AI never upgrades it (hoi4-ai-lab chains --fit)")
    }));
    warnings.extend(
        fit.odd
            .iter()
            .map(|d| format!("{d} (hoi4-ai-lab chains --fit)")),
    );

    for warning in &warnings {
        println!("warning: {warning}");
    }
    for error in &errors {
        println!("error: {error}");
    }
    println!("{} errors, {} warnings", errors.len(), warnings.len());
    Ok(errors.is_empty())
}
