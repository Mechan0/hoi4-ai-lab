//! Checks the replace_with chains: whether the AI can move on from one template to the next,
//! what each step costs in army XP, and steps that throw battalions away.
//!
//! The AI moves on from A to B once its closest template is at least `replace_at_match` like A
//! and at least `target_min_match` like B. Match scores only use the units, so a finished A
//! scores `match_score(A, B)` against B, which can be worked out from the files.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::conflicts::{percent, Conflicts, TargetId};
use crate::files::in_mod;
use crate::logic::not;
use crate::match_div::{clean_num, list_units, match_score, Division};
use crate::pdx::Block;
use crate::pdx::{Failure, Result};
use crate::run::find_game;

/// Player costs in the division designer, measured in game: adding, removing or swapping a
/// battalion costs 5, except the first battalion of a group the template doesn't have, which
/// costs 20. Adding or removing a support company costs 10, swapping one is free.
const BATTALION_XP: f64 = 5.0;
const NEW_GROUP_XP: f64 = 20.0;
const SUPPORT_XP: f64 = 10.0;

static UNIT_GROUPS: OnceLock<HashMap<String, String>> = OnceLock::new();

/// Keeps each battalion's `group` from the unit files, read once with the rest of the game.
pub fn set_unit_groups(units: &IndexMap<String, Block>) {
    let groups = units
        .iter()
        .filter_map(|(unit, settings)| Some((unit.clone(), settings.get("group")?.to_string())))
        .collect();
    let _ = UNIT_GROUPS.set(groups);
}

/// A battalion's group, or the battalion itself when the unit files haven't been read.
pub(crate) fn group_of(unit: &str) -> &str {
    UNIT_GROUPS
        .get()
        .and_then(|groups| groups.get(unit))
        .map_or(unit, String::as_str)
}

fn icon_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"GFX_div_templ_(\d+)").unwrap())
}

fn icons_in(folder: &Path, found: &mut HashSet<u32>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            icons_in(&path, found);
            continue;
        }
        if path.extension().map_or(true, |e| e != "gfx") {
            continue;
        }
        if let Ok(bytes) = fs::read(&path) {
            let text = crate::pdx::strip_comments(&String::from_utf8_lossy(&bytes));
            for cap in icon_re().captures_iter(&text) {
                if let Ok(n) = cap[1].parse() {
                    found.insert(n);
                }
            }
        }
    }
}

/// The custom_icon numbers that have a sprite, from the mod and the game. None when the game
/// can't be found, as most icons below 65 come from it.
pub fn known_icons() -> Option<HashSet<u32>> {
    let game = find_game(None).ok()?;
    let mut found = HashSet::new();
    icons_in(&game.join("interface"), &mut found);
    icons_in(&in_mod(&["interface"]), &mut found);
    Some(found)
}

/// Templates whose custom_icon has no sprite, so they show no icon.
pub fn check_icons(conflicts: &Conflicts) -> Vec<String> {
    let Some(known) = known_icons() else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for group in &conflicts.groups {
        for target in &group.targets {
            if let Some(icon) = target.icon {
                if !known.contains(&icon) {
                    warnings.push(format!(
                        "{}: {} uses custom_icon {icon}, which has no sprite (GFX_div_templ_{icon})",
                        group.file, target.name
                    ));
                }
            }
        }
    }
    warnings
}

fn with_icon(conflicts: &Conflicts, tid: TargetId) -> String {
    let target = conflicts.target(tid);
    match target.icon {
        Some(icon) => format!("{} (icon {icon})", target.name),
        None => target.name.clone(),
    }
}

/// What the AI pays compared to the player for a template change.
pub fn xp_factor() -> f64 {
    crate::defines::Defines::get().num("NAI.DIVISION_TEMPLATE_XP_COST_FACTOR")
}

/// The changes from one template to another.
pub struct Change {
    pub adds: IndexMap<String, f64>,
    pub removes: IndexMap<String, f64>,
    /// Support companies added (positive) or removed (negative), swaps not counted.
    pub support_changes: f64,
    /// What the player would pay, from the designer's costs.
    pub player_xp: f64,
}

pub fn change(from: &Division, to: &Division) -> Change {
    let mut adds = IndexMap::new();
    let mut removes = IndexMap::new();
    let mut groups: HashSet<&str> = from.regiments.keys().map(|u| group_of(u)).collect();
    let mut new_groups = 0.0;
    for (unit, &want) in &to.regiments {
        let has = from.regiments.get(unit).copied().unwrap_or(0.0);
        if want > has {
            adds.insert(unit.clone(), want - has);
            if groups.insert(group_of(unit)) {
                new_groups += 1.0;
            }
        }
    }
    for (unit, &has) in &from.regiments {
        let want = to.regiments.get(unit).copied().unwrap_or(0.0);
        if has > want {
            removes.insert(unit.clone(), has - want);
        }
    }
    let added: f64 = adds.values().sum();
    let removed: f64 = removes.values().sum();
    let support_changes = to.support.values().sum::<f64>() - from.support.values().sum::<f64>();
    Change {
        adds,
        removes,
        support_changes,
        player_xp: BATTALION_XP * added.max(removed)
            + (NEW_GROUP_XP - BATTALION_XP) * new_groups
            + SUPPORT_XP * support_changes.abs(),
    }
}

/// One replace_with link.
pub struct Step {
    pub from: TargetId,
    pub to: TargetId,
    /// How alike a finished `from` is to `to`.
    pub finished_match: f64,
    pub change: Change,
    /// `to` can be off while `from` is on.
    pub next_can_be_off: bool,
}

impl Step {
    /// The switch depends on a negative score passing a target_min_match of 0, and whether the
    /// game floors scores at 0 hasn't been measured.
    pub fn unverified(&self, conflicts: &Conflicts) -> bool {
        let from = conflicts.target(self.from);
        from.replace_at <= 1.0 && self.finished_match < 0.0 && from.min_match <= 0.0
    }

    pub fn can_switch(&self, conflicts: &Conflicts) -> bool {
        let from = conflicts.target(self.from);
        from.replace_at <= 1.0 && self.finished_match >= from.min_match
    }
}

/// The lowest and highest upgrade_prio a target can have, with every modifier that lowers it
/// or raises it applying at once.
fn prio_range(priority: &crate::conflicts::Priority) -> (f64, f64) {
    let factors = priority.modifiers.iter().filter_map(|m| m.factor);
    let low: f64 = factors.clone().filter(|f| *f < 1.0).product();
    let high: f64 = factors.filter(|f| *f > 1.0).product();
    (priority.base * low, priority.base * high)
}

/// A `replace_at_match` above 1 can't be reached, so the game moves on only when the next
/// template wins on upgrade_prio, as its documentation describes. That can happen unless the next
/// one's highest prio is never above this one's lowest.
fn by_prio_only(conflicts: &Conflicts, step: &Step) -> bool {
    let from = conflicts.target(step.from);
    let to = conflicts.target(step.to);
    from.replace_at > 1.0 && prio_range(&to.upgrade).1 > prio_range(&from.upgrade).0
}

/// Every replace_with link in the mod, in file order.
pub fn steps(conflicts: &Conflicts) -> Vec<Step> {
    let mut out = Vec::new();
    for (gi, group) in conflicts.groups.iter().enumerate() {
        for (ti, from) in group.targets.iter().enumerate() {
            let Some(name) = &from.replace_with else {
                continue;
            };
            let Some(to_index) = group.targets.iter().position(|t| &t.name == name) else {
                continue;
            };
            let to = &group.targets[to_index];
            let next_can_be_off =
                conflicts
                    .logic
                    .possible(&[&group.nations, &from.enable, &not(&to.enable)]);
            out.push(Step {
                from: (gi, ti),
                to: (gi, to_index),
                finished_match: match_score(&from.division, &to.division),
                change: change(&from.division, &to.division),
                next_can_be_off,
            });
        }
    }
    out
}

/// Chains that lead back to a template already in them.
fn loops(steps: &[Step]) -> Vec<Vec<TargetId>> {
    let mut found: Vec<Vec<TargetId>> = Vec::new();
    for start in steps {
        let mut path = vec![start.from];
        let mut current = start.to;
        while let Some(next) = steps.iter().find(|s| s.from == current) {
            if let Some(at) = path.iter().position(|&p| p == current) {
                let mut cycle = path[at..].to_vec();
                let lowest = cycle
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, t)| **t)
                    .map_or(0, |(i, _)| i);
                cycle.rotate_left(lowest);
                if !found.contains(&cycle) {
                    found.push(cycle);
                }
                break;
            }
            path.push(current);
            current = next.to;
        }
    }
    found
}

/// Problems for `check`: links the AI can never take, and loops.
pub fn check_chains(conflicts: &Conflicts) -> Vec<String> {
    let steps = steps(conflicts);
    let mut warnings = Vec::new();
    let unverified: Vec<&Step> = steps.iter().filter(|s| s.unverified(conflicts)).collect();
    if let Some(first) = unverified.first() {
        warnings.push(format!(
            "{} replace_with steps, such as {} -> {}, only hand over if the game counts a match below 0% as 0%, which hasn't been tested. Run `chain` on a group to see them",
            unverified.len(),
            conflicts.target(first.from).name,
            conflicts.target(first.to).name
        ));
    }
    for step in &steps {
        if step.can_switch(conflicts) || step.unverified(conflicts) || by_prio_only(conflicts, step)
        {
            continue;
        }
        let group = &conflicts.groups[step.from.0];
        let from = conflicts.target(step.from);
        let to = conflicts.target(step.to);
        if from.replace_at > 1.0 {
            warnings.push(format!(
                "{}: {} hands over to {} only by upgrade_prio, since a {} match can't be reached, but {}'s upgrade_prio is never above {}'s",
                group.file,
                from.name,
                to.name,
                percent(from.replace_at),
                to.name,
                from.name
            ));
        } else {
            warnings.push(format!(
                "{}: {} never hands over to {}: even a finished {} is only {} like {}, under its target_min_match of {}. It only gets there if {} wins on upgrade_prio by itself",
                group.file,
                from.name,
                to.name,
                from.name,
                percent(step.finished_match),
                to.name,
                percent(from.min_match),
                to.name
            ));
        }
    }
    for cycle in loops(&steps) {
        let group = &conflicts.groups[cycle[0].0];
        let mut names: Vec<&str> = cycle
            .iter()
            .map(|&t| conflicts.target(t).name.as_str())
            .collect();
        names.push(names[0]);
        warnings.push(format!(
            "{}: replace_with goes round in a loop: {}",
            group.file,
            names.join(" -> ")
        ));
    }
    warnings
}

fn describe_step(conflicts: &Conflicts, step: &Step, factor: f64) -> Vec<String> {
    let from = conflicts.target(step.from);
    let to = conflicts.target(step.to);
    let mut lines = vec![format!(
        "   {} -> {}",
        with_icon(conflicts, step.from),
        with_icon(conflicts, step.to)
    )];
    let verdict = if by_prio_only(conflicts, step) {
        format!(
            "once {} wins on upgrade_prio: a {} match can't be reached, so it never moves on by match",
            to.name,
            percent(from.replace_at)
        )
    } else if from.replace_at > 1.0 {
        format!(
            "never: needs a {} match, which no template can reach, and {}'s upgrade_prio is never above {}'s",
            percent(from.replace_at),
            to.name,
            from.name
        )
    } else if step.unverified(conflicts) {
        format!(
            "unknown: a finished {} is {} like {}; it needs {}, so it only hands over if the game counts a match below 0% as 0% (not tested)",
            from.name,
            percent(step.finished_match),
            to.name,
            percent(from.min_match)
        )
    } else if step.can_switch(conflicts) {
        let when = if from.replace_at <= 0.0 {
            "moves on straight away".to_string()
        } else {
            format!(
                "moves on once a template is {} like {}",
                percent(from.replace_at),
                from.name
            )
        };
        format!(
            "{when}; a finished {} is {} like {} (needs {})",
            from.name,
            percent(step.finished_match),
            to.name,
            percent(from.min_match)
        )
    } else {
        format!(
            "never by replace_with: a finished {} is only {} like {}, it needs {}. Only if {} wins on upgrade_prio by itself",
            from.name,
            percent(step.finished_match),
            to.name,
            percent(from.min_match),
            to.name
        )
    };
    lines.push(format!("      {verdict}"));

    let c = &step.change;
    let mut parts = Vec::new();
    if !c.adds.is_empty() {
        parts.push(format!("adds {}", list_units(&c.adds)));
    }
    if !c.removes.is_empty() {
        parts.push(format!("removes {}", list_units(&c.removes)));
    }
    if c.support_changes != 0.0 {
        let verb = if c.support_changes > 0.0 {
            "adds"
        } else {
            "removes"
        };
        let n = c.support_changes.abs();
        let companies = if n == 1.0 { "company" } else { "companies" };
        parts.push(format!("{verb} {} support {companies}", clean_num(n)));
    }
    if parts.is_empty() {
        parts.push("same units".to_string());
    }
    lines.push(format!(
        "      {}: about {} army XP for the AI ({} for a player)",
        parts.join(", "),
        clean_num((c.player_xp * factor * 100.0).round() / 100.0),
        clean_num(c.player_xp)
    ));
    if !c.removes.is_empty() {
        lines.push("      throws battalions away: extra units count against the match as much as missing ones".to_string());
    }
    if step.next_can_be_off {
        lines.push(format!(
            "      {} can be off while {} is on, so the chain can stop here until it's enabled",
            to.name, from.name
        ));
    }
    lines
}

/// The chains of a group, or of the group a template is in.
pub fn describe_chains(conflicts: &Conflicts, name: &str) -> Result<Vec<String>> {
    let group_index = conflicts
        .groups
        .iter()
        .position(|g| g.name == name)
        .or_else(|| {
            conflicts
                .groups
                .iter()
                .position(|g| g.targets.iter().any(|t| t.name == name))
        });
    let Some(gi) = group_index else {
        return Err(Failure(format!(
            "{name} is not an AI template or template group"
        )));
    };
    let group = &conflicts.groups[gi];
    let only_target = group.targets.iter().position(|t| t.name == name);
    let steps: Vec<Step> = steps(conflicts)
        .into_iter()
        .filter(|s| s.from.0 == gi)
        .collect();
    let factor = xp_factor();

    let mut lines = vec![format!(
        "{} ({}, {}): the AI pays {} of the player's XP cost",
        group.name,
        group.role_name(),
        group.file,
        percent(factor)
    )];
    let reached: Vec<usize> = steps.iter().map(|s| s.to.1).collect();
    let mut shown = 0;
    for (ti, _) in group.targets.iter().enumerate() {
        let starts_here = !reached.contains(&ti) && steps.iter().any(|s| s.from.1 == ti);
        if !starts_here {
            continue;
        }
        let mut chain = Vec::new();
        let mut current = ti;
        while let Some(step) = steps.iter().find(|s| s.from.1 == current) {
            if chain.iter().any(|s: &&Step| s.from.1 == step.to.1) {
                break;
            }
            chain.push(step);
            current = step.to.1;
        }
        if let Some(only) = only_target {
            if !chain.iter().any(|s| s.from.1 == only || s.to.1 == only) {
                continue;
            }
        }
        lines.push(String::new());
        if chain.len() > 1 {
            let names: Vec<&str> = std::iter::once(group.targets[ti].name.as_str())
                .chain(chain.iter().map(|s| conflicts.target(s.to).name.as_str()))
                .collect();
            lines.push(names.join(" -> "));
        }
        for step in &chain {
            lines.extend(describe_step(conflicts, step, factor));
        }
        shown += 1;
    }
    if shown == 0 {
        lines.push(String::new());
        lines.push("   no replace_with chains".to_string());
    }
    Ok(lines)
}

/// Line battalions: the template's battalions that some chain uses as a line battalion, such as
/// fireteams. Other second battalions, such as a tank division's motorized, aren't line.
fn line_battalions(division: &crate::match_div::Division) -> f64 {
    let line = crate::chain_gen::all_line_units();
    division
        .regiments
        .iter()
        .filter(|(u, _)| line.contains(*u))
        .map(|(_, n)| n)
        .sum()
}

/// The conditions written in the enable blocks of these targets, one per line of script.
/// With how many of the targets have each one.
fn written_conditions(file: &str, group: &str, targets: &[&str]) -> Vec<(crate::pdx::Node, usize)> {
    let path = in_mod(&["common", "ai_templates", file]);
    let Ok(root) = crate::pdx::parse(&path, None) else {
        return Vec::new();
    };
    let mut out: Vec<(crate::pdx::Node, usize)> = Vec::new();
    let block = root.get_block(group);
    for node in &block.nodes {
        if !targets.contains(&node.key.as_str()) {
            continue;
        }
        let enable = node
            .as_block()
            .map(|b| b.get_block("enable"))
            .unwrap_or_default();
        let mut here = HashSet::new();
        for n in &enable.nodes {
            if n.is_block() && n.key != "NOT" {
                continue;
            }
            let text = crate::pdx::render_inline(n);
            if !here.insert(text.clone()) {
                continue;
            }
            match out
                .iter_mut()
                .find(|(o, _)| crate::pdx::render_inline(o) == text)
            {
                Some(entry) => entry.1 += 1,
                None => out.push((n.clone(), 1)),
            }
        }
    }
    out
}

/// Side unit types that can get line battalions while the main infantry can't: targets of other
/// groups with line battalions that can be enabled while no infantry target with any is. Names
/// the conditions infantry's line templates all need but the side ones don't.
pub fn ahead_of_mainline(conflicts: &mut Conflicts, tag: Option<&str>) -> Vec<String> {
    use crate::logic::{and, is_nation, not, or};
    let mut warnings = Vec::new();
    let Some(main_index) = conflicts
        .groups
        .iter()
        .position(|g| g.name == "infantry_templates")
    else {
        return warnings;
    };
    // conditions written in infantry's templates, read before anything borrows `conflicts`.
    // Those in every one of them are taken as given: without them infantry isn't the mainline.
    let (written, given): (
        Vec<(String, crate::logic::Condition)>,
        Vec<crate::logic::Condition>,
    ) = {
        let main = &conflicts.groups[main_index];
        let all: Vec<String> = main.targets.iter().map(|t| t.name.clone()).collect();
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        let nodes = written_conditions(&main.file.clone(), &main.name.clone(), &all);
        let mut written = Vec::new();
        let mut given = Vec::new();
        for (n, count) in &nodes {
            let cond = conflicts.logic.condition(n);
            if *count == all.len() {
                given.push(cond);
            } else {
                written.push((crate::pdx::render_inline(n), cond));
            }
        }
        (written, given)
    };
    let conflicts: &Conflicts = conflicts;
    let main = &conflicts.groups[main_index];
    let lined: Vec<&crate::conflicts::Target> = main
        .targets
        .iter()
        .filter(|t| line_battalions(&t.division) > 0.0)
        .collect();
    if lined.is_empty() {
        return warnings;
    }
    let mut assumed = given;
    if let Some(t) = tag {
        assumed.push(is_nation(t));
    }
    let nation = and(assumed);
    if tag.is_some_and(|t| !main.allows(t)) {
        return warnings;
    }
    let none_lined = and(lined.iter().map(|t| not(&t.enable)).collect());
    let any_lined = or(lined.iter().map(|t| t.enable.clone()).collect());

    // what infantry's line templates can't do without: one condition, or one of two.
    let blocks = |without: &[&crate::logic::Condition]| -> bool {
        let mut parts: Vec<&crate::logic::Condition> = vec![&nation, &main.nations, &any_lined];
        let negated: Vec<crate::logic::Condition> = without.iter().map(|c| not(c)).collect();
        parts.extend(negated.iter());
        !conflicts.logic.possible(&parts)
    };
    let mut gates: Vec<(String, crate::logic::Condition)> = Vec::new();
    for (text, cond) in &written {
        if blocks(&[cond]) {
            gates.push((text.clone(), cond.clone()));
        }
    }
    if gates.is_empty() {
        for (i, (a_text, a)) in written.iter().enumerate() {
            for (b_text, b) in &written[i + 1..] {
                if blocks(&[a, b]) {
                    gates.push((
                        format!("{a_text} or {b_text}"),
                        crate::logic::or(vec![a.clone(), b.clone()]),
                    ));
                }
            }
        }
    }

    for group in &conflicts.groups {
        if group.name == main.name
            || group.roles.contains("infantry")
            || group.roles.contains("garrison")
        {
            continue;
        }
        if tag.is_some_and(|t| !group.allows(t)) {
            continue;
        }
        let mut ahead = Vec::new();
        for target in &group.targets {
            if line_battalions(&target.division) <= 0.0 {
                continue;
            }
            if conflicts.logic.possible(&[
                &nation,
                &group.nations,
                &main.nations,
                &target.enable,
                &none_lined,
            ]) {
                ahead.push(target);
            }
        }
        if ahead.is_empty() {
            continue;
        }
        let shown: Vec<String> = ahead
            .iter()
            .take(3)
            .map(|t| {
                format!(
                    "{} ({})",
                    t.name,
                    crate::match_div::list_units(&t.division.regiments)
                )
            })
            .collect();
        let more = if ahead.len() > 3 {
            format!(" and {} more", ahead.len() - 3)
        } else {
            String::new()
        };
        let skipped: Vec<&str> = gates
            .iter()
            .filter(|(_, g)| {
                ahead.iter().any(|t| {
                    conflicts
                        .logic
                        .possible(&[&nation, &group.nations, &t.enable, &not(g)])
                })
            })
            .map(|(text, _)| text.as_str())
            .collect();
        let why = if skipped.is_empty() {
            String::new()
        } else {
            format!(
                ". Infantry needs {} for any line battalions; these don't",
                skipped.join(", ")
            )
        };
        warnings.push(format!(
            "{}: {} can get line battalions while infantry has none: {}{more}{why}",
            group.file,
            group.name,
            shown.join(", ")
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdx::parse_text;

    fn div(script: &str) -> Division {
        Division::new(&parse_text(script, "test", None).unwrap())
    }

    #[test]
    fn prices_match_what_the_game_charged() {
        let units = parse_text(
            "infantry = { group = infantry } militia = { group = infantry } motorized = { group = mobile }",
            "test",
            None,
        )
        .unwrap();
        set_unit_groups(
            &units
                .keys()
                .into_iter()
                .map(|u| (u.to_string(), units.get_block(u)))
                .collect(),
        );
        let factor = 0.3;
        let infantry_b = div("regiments = { infantry = 9 } support = { demolitions_support = 1 }");

        // a new group: 20 for the first motorized, 5 for each other swap and the 10th
        let motorized = div("regiments = { motorized = 10 } support = { demolitions_support = 1 }");
        assert!((change(&infantry_b, &motorized).player_xp * factor - 19.5).abs() < 1e-9);

        // militia is in infantry's group: 9 changes at 5, and 10 for the removed support company
        let militia = div("regiments = { militia = 6 }");
        assert!((change(&infantry_b, &militia).player_xp * factor - 16.5).abs() < 1e-9);

        // one support company added
        let with_fireteam = div(
            "regiments = { infantry = 9 } support = { demolitions_support = 1 fireteam_support = 1 }",
        );
        assert!((change(&infantry_b, &with_fireteam).player_xp * factor - 3.0).abs() < 1e-9);

        // swapping a support company is free
        let swapped = div("regiments = { infantry = 9 } support = { fireteam_support = 1 }");
        assert_eq!(change(&infantry_b, &swapped).player_xp, 0.0);
    }
}
