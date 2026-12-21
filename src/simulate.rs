//! Where a nation's army XP for templates goes: replays a test run save by save, putting what the
//! measured rules predict next to what the AI actually changed, then projects the next changes
//! from the last save. Also checks an XP plan: the share of template changes each group should get.
//!
//! What's measured: match scores, each group's weight (upgrade_prio × (1 − best match)), and that
//! the AI aims straight at the best enabled target. What isn't, and is said in the output: whether
//! the AI picks a group in proportion to its weight or always the heaviest, and how it splits army
//! XP between templates, equipment and doctrines.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use indexmap::{IndexMap, IndexSet};

use crate::chains::{change, xp_factor};
use crate::conflicts::{percent, Conflicts, TargetId};
use crate::cost::Costs;
use crate::files::{exists, in_mod};
use crate::logic::Condition;
use crate::match_div::{clean_num, list_units, match_score, Division};
use crate::outlook::ratios_in;
use crate::pdx::{parse, Failure, Result};
use crate::report::Report;
use crate::run::runs_in;
use crate::save::{each_save, Save, SavedNation};
use crate::xp::{self, Owned};

const SHOWN_GROUPS: usize = 4;

pub fn plan_path() -> PathBuf {
    in_mod(&["templates", "config", "ai_xp_plan.txt"])
}

fn owned_of(saved: &SavedNation) -> Vec<Owned> {
    xp::owned_from_save(saved)
}

fn round1(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

/// Picks the owned template the AI upgrades from for `group_roles` (using role-boosted matching
/// when roles are known, else raw closest match).
fn source_for<'a>(
    owned: &'a [Owned],
    aim: &Division,
    group_roles: Option<&IndexSet<String>>,
) -> Option<&'a Owned> {
    let name = match group_roles {
        Some(roles) => xp::closest_for_roles(owned, aim, roles).map(|(n, _, _)| n)?,
        None => xp::closest(owned, aim).map(|(n, _)| n)?,
    };
    owned.iter().find(|o| o.name == name)
}

/// What the AI builds of `aim`: all of it, or with `unlocked`, only the units it can build.
fn built_of(aim: &Division, unlocked: Option<&HashSet<String>>) -> Division {
    match unlocked.filter(|u| !u.is_empty()) {
        Some(u) => aim.buildable(u),
        None => aim.clone(),
    }
}

/// What changing the nation's closest template into `aim` costs, in army XP for the AI. With
/// `unlocked`, only the units it can build are priced, as the AI leaves the rest out.
fn cost_to(
    owned: &[Owned],
    aim: &Division,
    group_roles: Option<&IndexSet<String>>,
    unlocked: Option<&HashSet<String>>,
) -> f64 {
    let Some(source) = source_for(owned, aim, group_roles) else {
        return 0.0;
    };
    change(&source.division, &built_of(aim, unlocked)).player_xp * xp_factor()
}

/// What to say when the nation can't build all of `aim`: it builds the rest, then every update
/// after that fails until it can (Tests E and F).
fn stops_short(aim: &Division, unlocked: &HashSet<String>) -> Option<String> {
    let locked: Vec<&str> = aim
        .units
        .keys()
        .filter(|u| !unlocked.contains(*u))
        .map(String::as_str)
        .collect();
    if locked.is_empty() || unlocked.is_empty() {
        return None;
    }
    Some(format!(
        "; can't build {} yet, so it builds the rest ({} of the target), then every update for this group fails until it can",
        locked.join(", "),
        percent(match_score(&aim.buildable(unlocked), aim))
    ))
}

fn cost_text(xp: f64) -> String {
    format!("{} XP", clean_num(round1(xp)))
}

/// One predicted template change. `aim` is None when the save doesn't settle what the group
/// aims for, and the projection stops there.
pub struct Pick {
    pub group: usize,
    pub aim: Option<TargetId>,
    pub targets: usize,
    pub chance: (f64, f64),
    pub xp: f64,
}

/// The most likely next template changes, in order, with fixed facts. Each change makes the
/// group's closest template its aim, which drops that group's match gap to the 1% floor (or moves
/// it on to the next target in its replace_with chain). Groups with no target switched on, at 100%
/// match, or with nothing left they can add are skipped as they can't advance further.
pub fn next_changes(
    conflicts: &Conflicts,
    tag: &str,
    facts: &Condition,
    owned: &[Owned],
    unlocked: Option<&HashSet<String>>,
    limit: usize,
) -> Vec<Pick> {
    let mut owned: Vec<Owned> = owned.to_vec();
    let mut picks = Vec::new();
    for _ in 0..limit {
        let weights = xp::weights(conflicts, tag, facts, &owned, unlocked);
        let Some(top) = weights
            .iter()
            .filter(|g| {
                g.weight.1 > 0.0
                    && !g.aims.is_empty()
                    && !g.stuck
                    && g.best.as_ref().map_or(true, |(_, s)| *s < 1.0 - 1e-6)
            })
            .max_by(|a, b| a.pick.1.total_cmp(&b.pick.1))
        else {
            break;
        };
        let [aim] = top.aims.as_slice() else {
            picks.push(Pick {
                group: top.group,
                aim: None,
                targets: top.aims.len(),
                chance: top.pick,
                xp: 0.0,
            });
            break;
        };
        let group = &conflicts.groups[top.group];
        let division = built_of(&conflicts.target(*aim).division, unlocked);
        let xp = cost_to(&owned, &division, Some(&group.roles), None);
        picks.push(Pick {
            group: top.group,
            aim: Some(*aim),
            targets: 1,
            chance: top.pick,
            xp,
        });
        owned.push(Owned {
            name: conflicts.target(*aim).name.clone(),
            division,
            roles: group.roles.iter().cloned().collect(),
        });
    }
    picks
}

/// Templates added or changed between two saves.
fn changed(before: &SavedNation, after: &SavedNation) -> Vec<(String, Division, Option<Division>)> {
    let old: HashMap<i64, &Division> = before
        .templates
        .iter()
        .map(|t| (t.id, &t.division))
        .collect();
    let mut out = Vec::new();
    for t in &after.templates {
        let mut name = t.name.trim_matches('"').to_string();
        if let Some(role) = &t.role {
            name.push_str(&format!(" [role {role}]"));
        }
        let fielded: usize = after
            .divisions
            .iter()
            .filter(|(d, _)| d.id == t.id)
            .map(|(_, n)| n)
            .sum();
        if fielded > 0 {
            name.push_str(&format!(" [{fielded} divisions]"));
        }
        match old.get(&t.id) {
            None => out.push((name, t.division.clone(), None)),
            Some(prev) if prev.units != t.division.units => {
                out.push((name, t.division.clone(), Some((*prev).clone())))
            }
            _ => {}
        }
    }
    out
}

/// The AI template a division is closest to, among the groups the nation may use.
fn closest_target(
    conflicts: &Conflicts,
    tag: &str,
    division: &Division,
) -> Option<(TargetId, f64)> {
    let mut best: Option<(TargetId, f64)> = None;
    for (gi, group) in conflicts.groups.iter().enumerate() {
        if !group.allows(tag) {
            continue;
        }
        for (ti, target) in group.targets.iter().enumerate() {
            let score = match_score(division, &target.division);
            if best.map_or(true, |(_, s)| score > s) {
                best = Some(((gi, ti), score));
            }
        }
    }
    best
}

/// The saves to replay: a save, or the saves of a test run, or of the first run of a test.
fn saves_from(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_path_buf()];
    }
    let runs = runs_in(path);
    if let Some(run) = runs.first() {
        return run.saves.clone();
    }
    let mut saves: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| crate::save::is_save_name(&p.to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();
    saves.sort();
    saves
}

/// The plan: group -> share of template changes, from `default` and the nation's own block.
fn read_plan(tag: &str) -> Result<IndexMap<String, f64>> {
    let mut plan = IndexMap::new();
    if !exists(&plan_path()) {
        return Ok(plan);
    }
    let root = parse(&plan_path(), None)?;
    for key in ["default", tag] {
        if let Some(block) = root.get_block_ref(key) {
            if key == tag {
                plan.clear();
            }
            for node in &block.nodes {
                if let Some(n) = node.as_text().and_then(|t| t.parse::<f64>().ok()) {
                    plan.insert(node.key.clone(), n);
                }
            }
        }
    }
    Ok(plan)
}

/// Compares the plan with each group's upgrade_prio under these facts: when every group is
/// equally far from its aim, its share of template changes is its upgrade_prio over the total.
fn check_plan(
    conflicts: &Conflicts,
    tag: &str,
    facts: &Condition,
    plan: &IndexMap<String, f64>,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut prios: IndexMap<String, (f64, f64)> = IndexMap::new();
    for group in &conflicts.groups {
        if !group.allows(tag) || !conflicts.logic.possible(&[facts, &group.nations]) {
            continue;
        }
        let (mut low, high) = conflicts.range_of(&group.upgrade, &group.nations, &[facts]);
        if conflicts
            .logic
            .possible(&[facts, &crate::logic::not(&group.nations)])
        {
            low = 0.0;
        }
        if high > 0.0 || plan.contains_key(&group.name) {
            prios.insert(group.name.clone(), (low, high));
        }
    }
    let lows: f64 = prios.values().map(|p| p.0).sum();
    let highs: f64 = prios.values().map(|p| p.1).sum();
    let plan_total: f64 = plan.values().sum();
    if highs <= 0.0 || plan_total <= 0.0 {
        return lines;
    }
    let share = |mine: f64, others: f64| {
        if mine + others > 0.0 {
            mine / (mine + others)
        } else {
            0.0
        }
    };
    lines.push("   group                                   plan   now          upgrade_prio now -> for the plan".to_string());
    let mut names: Vec<&String> = plan.keys().collect();
    for name in prios.keys() {
        if !plan.contains_key(name) {
            names.push(name);
        }
    }
    // keep the largest planned group's upgrade_prio, and scale the others to the plan.
    let anchor = plan
        .iter()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .and_then(|(name, share)| {
            prios
                .get(name)
                .filter(|p| p.0 == p.1)
                .map(|p| (p.1, *share))
        });
    for name in names {
        let want = plan.get(name).copied().unwrap_or(0.0) / plan_total;
        let (low, high) = prios.get(name).copied().unwrap_or((0.0, 0.0));
        let now = (share(low, highs - high), share(high, lows - low));
        let target_prio = match anchor {
            Some((anchor_prio, anchor_share)) if anchor_share > 0.0 => clean_num(round1(
                anchor_prio * plan.get(name).copied().unwrap_or(0.0) / anchor_share,
            ))
            .to_string(),
            _ => "?".to_string(),
        };
        let off = if want > 0.0 && (now.1 < want / 2.0 || now.0 > want * 2.0) {
            "  <- off plan"
        } else if want > 0.0 && (now.0 < want / 2.0 || now.1 > want * 2.0) {
            "  <- can be off plan"
        } else if want == 0.0 && now.1 >= 0.05 {
            "  <- not in the plan"
        } else {
            ""
        };
        let prio_text = if low == high {
            clean_num(round1(high)).to_string()
        } else {
            format!("{} to {}", clean_num(round1(low)), clean_num(round1(high)))
        };
        lines.push(format!(
            "   {name:40} {:>5}  {:>11}  {prio_text} -> {target_prio}{off}",
            percent(want),
            xp_range(now)
        ));
    }
    lines
}

pub fn simulate(path: &Path, tag: &str, changes: usize) -> Result<Vec<String>> {
    let saves = saves_from(path);
    if saves.is_empty() {
        return Err(Failure(format!("no saves in {}", path.display())));
    }
    let mut report = Report::load()?;
    let costs = Costs::new(&report.access.game);
    let plan = read_plan(tag)?;
    let factor = xp_factor();
    let mut out = vec![
        format!(
            "{tag}: where army XP for templates goes. The AI pays {} of the player's XP cost.",
            percent(factor)
        ),
        "Not measured yet: whether the AI picks a group in proportion to its chance or always the most likely, and how much army XP goes to equipment and doctrines instead.".to_string(),
    ];

    let mut previous: Option<(Save, [Option<f64>; 3])> = None;
    let mut last_facts: Option<Condition> = None;
    let mut spent_seen = 0.0;
    let mut months = 0.0;
    let mut first_xp: Option<f64> = None;
    let mut last_xp = 0.0;
    each_save(&saves, None, |_, save| {
        let Some(saved) = save.nations.get(tag) else {
            return Ok(());
        };
        let facts = report.facts_for(saved, &save);
        let owned = owned_of(saved);
        let unlocked = report.unlocked_units(saved);
        let conflicts = &report.access.game.conflicts;
        let weights = xp::weights(conflicts, tag, &facts, &owned, Some(&unlocked));

        out.push(String::new());
        let xp_now = saved.army_xp.unwrap_or(0.0);
        let show = |d: Option<f64>| d.map_or("?".to_string(), |d| clean_num(d).to_string());
        out.push(format!(
            "{}: {} army XP, desire: template {}, equipment {}, doctrine {}",
            save.date,
            clean_num(round1(xp_now)),
            show(saved.template_desire),
            show(saved.equipment_desire),
            show(saved.doctrine_desire)
        ));

        out.extend(special_forces_lines(&report, &costs, saved, &facts));

        if let Some((prev, prev_desire)) = &previous {
            let prev_saved = prev.nations.get(tag).unwrap();
            let prev_owned = owned_of(prev_saved);
            let found = changed(prev_saved, saved);
            if found.is_empty() {
                out.push("   changed since the last save: nothing".to_string());
            }
            for (name, division, before) in &found {
                let target = closest_target(conflicts, tag, division);
                let xp_cost = match before {
                    Some(b) => change(b, division).player_xp * factor,
                    None => {
                        let roles = target.map(|((gi, _), _)| &conflicts.groups[gi].roles);
                        cost_to(&prev_owned, division, roles, None)
                    }
                };
                spent_seen += xp_cost;
                let what = if before.is_some() { "changed" } else { "new" };
                let aim = target
                    .map(|((gi, ti), s)| {
                        format!(
                            ", closest to {} ({}) at {}",
                            conflicts.groups[gi].targets[ti].name,
                            conflicts.groups[gi].name,
                            percent(s)
                        )
                    })
                    .unwrap_or_default();
                out.push(format!(
                    "   {what}: {name}: {}{aim}, about {}",
                    list_units(&division.regiments),
                    cost_text(xp_cost)
                ));
            }
            let now = [
                saved.template_desire,
                saved.equipment_desire,
                saved.doctrine_desire,
            ];
            let mut reset = Vec::new();
            for (i, what) in ["template", "equipment", "doctrine"].iter().enumerate() {
                if let (Some(n), Some(p)) = (now[i], prev_desire[i]) {
                    if n < p {
                        reset.push(*what);
                    }
                }
            }
            let prev_xp = prev_saved.army_xp.unwrap_or(0.0);
            if !reset.is_empty() || (xp_now - prev_xp).abs() >= 0.5 {
                out.push(format!(
                    "   army XP {:+}; desire reset (spent): {}",
                    clean_num(round1(xp_now - prev_xp)),
                    if reset.is_empty() {
                        "none".to_string()
                    } else {
                        reset.join(", ")
                    }
                ));
            }
            months += months_between(&prev.date, &save.date);
        }

        let shown: Vec<_> = weights
            .iter()
            .filter(|g| g.weight.1 > 0.0)
            .take(SHOWN_GROUPS)
            .collect();
        if shown.is_empty() {
            out.push("   no group wants a template change".to_string());
        }
        for g in shown {
            let group = &conflicts.groups[g.group];
            let mut text = format!("   {} {}", xp_range(g.pick), group.name);
            if let [aim] = g.aims.as_slice() {
                let target = conflicts.target(*aim);
                let xp_cost = cost_to(
                    &owned,
                    &target.division,
                    Some(&group.roles),
                    Some(&unlocked),
                );
                let best = match (&g.role_best, &g.best) {
                    (Some((rn, raw, boosted)), Some((bn, _))) if rn != bn => format!(
                        " from {rn} ({}, role-boosted {}; best all {bn})",
                        percent(*raw),
                        percent(*boosted)
                    ),
                    (_, Some((n, s))) => format!(" from {n} ({})", percent(*s)),
                    _ => String::new(),
                };
                text.push_str(&format!(
                    " -> {}{best}, {}",
                    target.name,
                    cost_text(xp_cost)
                ));
                if xp_cost > xp_now {
                    text.push_str(", more than it has");
                }
                text.push_str(&ic_text(
                    &costs,
                    saved,
                    &owned,
                    &target.division,
                    Some(&group.roles),
                ));
                if let Some(warning) = stops_short(&target.division, &unlocked) {
                    text.push_str(&warning);
                }
            } else {
                text.push_str(&format!(" -> one of {} targets", g.aims.len()));
            }
            out.push(text);
        }

        first_xp.get_or_insert(xp_now);
        last_xp = xp_now;
        let desire = [
            saved.template_desire,
            saved.equipment_desire,
            saved.doctrine_desire,
        ];
        last_facts = Some(facts);
        previous = Some((save, desire));
        Ok(())
    })?;

    let (Some((save, _)), Some(facts)) = (previous, last_facts) else {
        return Err(Failure(format!("{tag} isn't in these saves")));
    };
    let saved = save.nations.get(tag).unwrap();
    let owned = owned_of(saved);
    let unlocked = report.unlocked_units(saved);
    let conflicts = &report.access.game.conflicts;

    out.push(String::new());
    out.push(format!(
        "From {}, the most likely next template changes:",
        save.date
    ));
    let picks = next_changes(conflicts, tag, &facts, &owned, Some(&unlocked), changes);
    if picks.is_empty() {
        out.push(
            "   none: every group it may use is at its aim, or has upgrade_prio 0".to_string(),
        );
    }
    let mut total = 0.0;
    for (i, p) in picks.iter().enumerate() {
        let Some(aim) = p.aim else {
            out.push(format!(
                "   {}. {} ({} likely), but it aims for one of {} targets depending on things the save doesn't settle, so the projection stops here",
                i + 1,
                conflicts.groups[p.group].name,
                xp_range(p.chance),
                p.targets
            ));
            break;
        };
        total += p.xp;
        out.push(format!(
            "   {}. {} -> {} ({} likely), {}, {} XP in all",
            i + 1,
            conflicts.groups[p.group].name,
            conflicts.target(aim).name,
            xp_range(p.chance),
            cost_text(p.xp),
            clean_num(round1(total))
        ));
    }

    if months > 0.0 {
        if let Some(start) = first_xp {
            let earned = last_xp - start + spent_seen;
            out.push(String::new());
            out.push(format!(
                "Over {} months it gained {} army XP and spent about {} on the template changes above ({} a month). Spending on equipment and doctrines isn't counted, so the real income is higher.",
                clean_num(months.round()),
                clean_num(round1(last_xp - start)),
                clean_num(round1(spent_seen)),
                clean_num(round1(earned / months))
            ));
        }
    }

    if !plan.is_empty() {
        out.push(String::new());
        out.push(format!(
            "XP plan ({}): each group's share of template changes when all are equally far from their aim, at {}:",
            plan_path().display(),
            save.date
        ));
        out.extend(check_plan(conflicts, tag, &facts, &plan));
    }
    Ok(out)
}

/// IC for one division of `aim`, and to refit the divisions of the template closest to it.
fn ic_text(
    costs: &Costs,
    saved: &SavedNation,
    owned: &[Owned],
    aim: &Division,
    group_roles: Option<&IndexSet<String>>,
) -> String {
    let each = costs.division_ic_with(aim, &saved.techs);
    let mut text = format!("; {} IC a division", clean_num(each.round()));
    if let Some(source) = source_for(owned, aim, group_roles) {
        let name = source.name.as_str();
        let from = &source.division;
        let fielded: usize = saved
            .divisions
            .iter()
            .filter(|(t, _)| t.name.trim_matches('"') == name)
            .map(|(_, n)| n)
            .sum();
        if fielded > 0 {
            let refit = costs.refit_ic(from, aim, &saved.techs) * fielded as f64;
            let daily = costs.daily_ic(saved.factories);
            let days = if daily > 0.0 {
                format!(
                    ", {} days of all {} factories",
                    clean_num((refit / daily).round()),
                    clean_num(saved.factories)
                )
            } else {
                String::new()
            };
            text.push_str(&format!(
                ", refitting its {fielded} divisions {} IC{days}",
                clean_num(refit.round())
            ));
        }
    }
    text
}

/// Special forces in the field against the cap before modifiers, and what the role ratios want.
fn special_forces_lines(
    report: &Report,
    costs: &Costs,
    saved: &SavedNation,
    facts: &Condition,
) -> Vec<String> {
    let mut special = 0.0;
    let mut other = 0.0;
    for (template, n) in &saved.divisions {
        let n = *n as f64;
        special += costs.special_in(&template.division) * n;
        other += template
            .division
            .regiments
            .iter()
            .filter(|(u, _)| !costs.is_special(u))
            .map(|(_, c)| c)
            .sum::<f64>()
            * n;
    }
    let cap = costs.base_cap(other);
    let mut lines = vec![format!(
        "   special forces: {} battalions in the field; the cap before bonuses is {} ({}% of {} other battalions, at least {})",
        clean_num(special),
        clean_num(cap.round()),
        clean_num(costs.cap_base * 100.0),
        clean_num(other),
        clean_num(costs.cap_min)
    )];

    let conflicts = &report.access.game.conflicts;
    let ratios = ratios_in(&conflicts.logic, facts, &report.strategies).ratios;
    let special_role = |role: &str| {
        conflicts.groups.iter().any(|g| {
            g.roles.contains(role)
                && g.targets
                    .iter()
                    .filter(|t| {
                        costs.special_in(&t.division) * 2.0
                            > t.division.regiments.values().sum::<f64>()
                    })
                    .count()
                    * 2
                    > g.targets.len()
        })
    };
    let total: f64 = ratios.values().filter(|v| **v > 0.0).sum();
    let wanted: Vec<(&String, f64)> = ratios
        .iter()
        .filter(|(r, v)| **v > 0.0 && special_role(r))
        .map(|(r, v)| (r, *v))
        .collect();
    let wanted_share: f64 = wanted.iter().map(|(_, v)| v).sum::<f64>() / total.max(1.0);
    let army = special + other;
    if !wanted.is_empty() && army > 0.0 {
        let allowed = cap / army;
        let names: Vec<String> = wanted
            .iter()
            .map(|(r, v)| format!("{r} {}", clean_num(*v)))
            .collect();
        let mut text = format!(
            "   role ratios want {} special forces ({}); the cap before bonuses allows {} of an army this size",
            percent(wanted_share),
            names.join(", "),
            percent(allowed)
        );
        if wanted_share > allowed {
            text.push_str(", so without bonuses the AI can't reach its ratio");
        }
        lines.push(text);
    }
    lines
}

fn xp_range(pick: (f64, f64)) -> String {
    if percent(pick.0) == percent(pick.1) {
        percent(pick.1)
    } else {
        format!("{} to {}", percent(pick.0), percent(pick.1))
    }
}

fn months_between(from: &str, to: &str) -> f64 {
    let parse = |d: &str| -> (f64, f64) {
        let parts: Vec<f64> = d
            .trim_matches('"')
            .split('.')
            .filter_map(|p| p.parse().ok())
            .collect();
        (
            parts.first().copied().unwrap_or(0.0),
            parts.get(1).copied().unwrap_or(1.0),
        )
    };
    let (y1, m1) = parse(from);
    let (y2, m2) = parse(to);
    (y2 - y1) * 12.0 + (m2 - m1)
}
