//! Which template group the AI spends army XP on next, and how close each group is to its aim.
//!
//! Measured in `imgui show ai_templates` (Tests B to F):
//! - Role weight = upgrade_prio * max(1 - best (all) match, 0.01) * min(days since last failed update, 60) / 60,
//!   where 60 is `DIVISION_DESIGN_MAX_FAILED_DAYS`. The days run in hours, so the factor climbs 1/60 a day.
//! - A group with no target switched on still weighs its whole upgrade_prio.
//! - An update that can add nothing fails: the target's other units are all locked, or the group
//!   is already at match 1. Building towards a target minus a locked unit is a success. The
//!   exception: if no template has the group's role yet, the AI makes a free copy of its closest
//!   template for the role, a success.
//!
//! Not measured yet, so treat what they change as estimates:
//! - A group that fails on every update is damped to 1/60. How low its day factor settles
//!   depends on how often it's picked; Tests C and F saw 0/60 to 16/60.
//! - What a group with no target switched on does when it's picked.
//! - When picking which existing template to copy/upgrade for a role, templates tied to that role
//!   (by their saved `role` or active training orders) have their match multiplied by
//!   `DIVISION_MATCH_ROLE_BOOST_FACTOR`. The defines only say it boosts the score.

use std::collections::{HashMap, HashSet};

use indexmap::IndexSet;

use crate::conflicts::{percent, AimAt, Conflicts, TargetId};
use crate::defines::Defines;
use crate::logic::{not, Condition};
use crate::match_div::{match_score, Division};
use crate::save::SavedNation;

const AIMS_SHOWN: usize = 3;
/// Measured in game: even at 100% match, `1 - match` never drops below 0.01.
const MIN_MATCH_GAP: f64 = 0.01;

/// A division template the nation has, such as a starting one or one from a save.
#[derive(Clone)]
pub struct Owned {
    pub name: String,
    pub division: Division,
    /// Roles this template is tied to (from its saved `role` or active training conveyor orders).
    pub roles: HashSet<String>,
}

impl Owned {
    pub fn untied(name: String, division: Division) -> Self {
        Self {
            name,
            division,
            roles: HashSet::new(),
        }
    }
}

/// Builds a nation's owned templates from a save, attaching role ties from both the template's
/// `role` field and any active training orders in `deployment`.
pub fn owned_from_save(saved: &SavedNation) -> Vec<Owned> {
    let mut ties: HashMap<i64, HashSet<String>> = HashMap::new();
    for t in &saved.templates {
        if let Some(r) = &t.role {
            ties.entry(t.id).or_default().insert(r.clone());
        }
    }
    for o in &saved.training {
        if let Some(t) = &o.template {
            ties.entry(t.id).or_default().insert(o.role.clone());
        }
    }
    saved
        .templates
        .iter()
        .map(|t| Owned {
            name: t.name.trim_matches('"').to_string(),
            division: t.division.clone(),
            roles: ties.remove(&t.id).unwrap_or_default(),
        })
        .collect()
}

pub struct GroupWeight {
    pub group: usize,
    pub prio: (f64, f64),
    pub aims: Vec<TargetId>,
    /// The template closest to the aim (Best (all)), when there is only one aim.
    pub best: Option<(String, f64)>,
    /// The template closest to the aim with `DIVISION_MATCH_ROLE_BOOST_FACTOR` applied, when it
    /// differs from `best`: `(name, raw_score, boosted_score)`.
    pub role_best: Option<(String, f64, f64)>,
    pub best_range: (f64, f64),
    /// An update can add nothing to the aim (see [`nothing_to_add`]) and a template already has
    /// the group's role, so updates fail, damping the group's weight by 1/max_failed_days.
    pub stuck: bool,
    pub weight: (f64, f64),
    pub pick: (f64, f64),
}

/// The closest of the nation's templates to a target ("Best (all)"), without role boost.
pub fn closest<'a>(owned: &'a [Owned], target: &Division) -> Option<(&'a str, f64)> {
    let mut top: Option<(&str, f64)> = None;
    for o in owned {
        let score = match_score(&o.division, target);
        if top.map_or(true, |(_, s)| score > s) {
            top = Some((o.name.as_str(), score));
        }
    }
    top
}

/// The closest of the nation's templates to a target when `DIVISION_MATCH_ROLE_BOOST_FACTOR` is
/// applied to templates tied to any role in `group_roles`. Returns `(name, raw_score, boosted_score)`.
pub fn closest_for_roles<'a>(
    owned: &'a [Owned],
    target: &Division,
    group_roles: &IndexSet<String>,
) -> Option<(&'a str, f64, f64)> {
    let boost = Defines::get().num("NAI.DIVISION_MATCH_ROLE_BOOST_FACTOR");
    let mut top: Option<(&str, f64, f64)> = None;
    for o in owned {
        let raw = match_score(&o.division, target);
        let tied = o.roles.iter().any(|r| group_roles.contains(r));
        let boosted = if tied && raw > 0.0 { raw * boost } else { raw };
        if top.map_or(true, |(_, _, b)| boosted > b) {
            top = Some((o.name.as_str(), raw, boosted));
        }
    }
    top
}

/// Follows `replace_with` from the template a group picked: once the closest template is at
/// least `replace_at_match` like it, and at least `target_min_match` like the next one, the AI
/// aims for the next one instead.
pub fn follow_chain(conflicts: &Conflicts, start: TargetId, owned: &[Owned]) -> TargetId {
    let mut current = start;
    let mut seen = vec![start];
    loop {
        let target = conflicts.target(current);
        let Some(next_name) = &target.replace_with else {
            return current;
        };
        let group = &conflicts.groups[current.0];
        let Some(next) = group.targets.iter().position(|t| &t.name == next_name) else {
            return current;
        };
        let next = (current.0, next);
        if seen.contains(&next) {
            return current;
        }
        let here = closest(owned, &target.division).map_or(0.0, |(_, s)| s);
        let there = closest(owned, &conflicts.target(next).division).map_or(0.0, |(_, s)| s);
        if here < target.replace_at || there < target.min_match {
            return current;
        }
        seen.push(next);
        current = next;
    }
}

/// Whether an update towards `target` can add nothing: `copied` (the template the AI would copy)
/// already has every unit of it the nation can build, at the target's count. Without `unlocked`,
/// every unit counts as buildable.
fn nothing_to_add(
    copied: Option<&Division>,
    target: &Division,
    unlocked: Option<&HashSet<String>>,
) -> bool {
    let unlocked = unlocked.filter(|u| !u.is_empty());
    target
        .units
        .iter()
        .filter(|(unit, _)| unlocked.is_none_or(|u| u.contains(*unit)))
        .all(|(unit, &wanted)| {
            let has = copied.map_or(0.0, |c| c.units.get(unit).copied().unwrap_or(0.0));
            (has - wanted).abs() < 1e-6
        })
}

/// Whether one of the nation's templates already has one of the group's roles, so an update
/// that can add nothing fails instead of making a free copy.
fn has_role_template(owned: &[Owned], group_roles: &IndexSet<String>) -> bool {
    owned
        .iter()
        .any(|o| o.roles.iter().any(|r| group_roles.contains(r)))
}

/// Every group the nation may use, with its share of template XP. Ranges where the facts
/// don't settle it. Aims an update can add nothing to are damped by
/// `1 / DIVISION_DESIGN_MAX_FAILED_DAYS` once a template has the group's role. `unlocked` (from
/// a save's `unlocked_subunits` or researched techs) says which units can be built.
pub fn weights(
    conflicts: &Conflicts,
    tag: &str,
    facts: &Condition,
    owned: &[Owned],
    unlocked: Option<&HashSet<String>>,
) -> Vec<GroupWeight> {
    let logic = &conflicts.logic;
    let max_failed_days = Defines::get()
        .num("NAI.DIVISION_DESIGN_MAX_FAILED_DAYS")
        .max(1.0);
    let fail_damping = 1.0 / max_failed_days;

    let mut out = Vec::new();
    for (gi, group) in conflicts.groups.iter().enumerate() {
        if !group.allows(tag) {
            continue;
        }
        let mut prio = (0.0, 0.0);
        if logic.possible(&[facts, &group.nations]) {
            prio = conflicts.range_of(&group.upgrade, &group.nations, &[facts]);
            if logic.possible(&[facts, &not(&group.nations)]) {
                prio.0 = 0.0;
            }
        }

        let mut aims: Vec<TargetId> = match conflicts.aim_in(gi, facts) {
            AimAt::One(tid) => vec![tid],
            AimAt::OneOf(tids) => tids,
            AimAt::Nothing => Vec::new(),
        };
        for aim in &mut aims {
            *aim = follow_chain(conflicts, *aim, owned);
        }
        aims.dedup();
        let mut best = None;
        let mut role_best = None;
        let mut best_range = (f64::INFINITY, f64::NEG_INFINITY);
        let can_fail = has_role_template(owned, &group.roles);
        let mut any_stuck = false;
        let mut all_stuck = can_fail && !aims.is_empty();

        for &tid in &aims {
            let target_div = &conflicts.target(tid).division;
            let top = closest(owned, target_div);
            let score = top.map_or(0.0, |(_, s)| s);
            best_range.0 = f64::min(best_range.0, score);
            best_range.1 = f64::max(best_range.1, score);
            let copy = closest_for_roles(owned, target_div, &group.roles);
            let copied = copy.and_then(|(rn, _, _)| owned.iter().find(|o| o.name == rn));
            let stuck =
                can_fail && nothing_to_add(copied.map(|o| &o.division), target_div, unlocked);
            any_stuck |= stuck;
            all_stuck &= stuck;

            if aims.len() == 1 {
                best = top.map(|(n, s)| (n.to_string(), s));
                if let Some((rn, raw, boosted)) = copy {
                    if best.as_ref().is_none_or(|(bn, _)| bn != rn) || (boosted - raw).abs() > 1e-6
                    {
                        role_best = Some((rn.to_string(), raw, boosted));
                    }
                }
            }
        }

        let weight = if aims.is_empty() {
            best_range = (0.0, 0.0);
            prio
        } else {
            let gap_low = (1.0 - best_range.1).max(MIN_MATCH_GAP);
            let gap_high = (1.0 - best_range.0).max(MIN_MATCH_GAP);
            let low_factor = if any_stuck { fail_damping } else { 1.0 };
            let high_factor = if all_stuck { fail_damping } else { 1.0 };
            (
                prio.0 * gap_low * low_factor,
                prio.1 * gap_high * high_factor,
            )
        };
        out.push(GroupWeight {
            group: gi,
            prio,
            aims,
            best,
            role_best,
            best_range,
            stuck: all_stuck,
            weight,
            pick: (0.0, 0.0),
        });
    }

    let lows: f64 = out.iter().map(|g| g.weight.0).sum();
    let highs: f64 = out.iter().map(|g| g.weight.1).sum();
    for g in &mut out {
        let (low, high) = g.weight;
        let share = |mine: f64, others: f64| {
            if mine + others > 0.0 {
                mine / (mine + others)
            } else {
                0.0
            }
        };
        g.pick = (share(low, highs - high), share(high, lows - low));
    }
    out.sort_by(|a, b| b.pick.1.total_cmp(&a.pick.1));
    out
}

fn range(low: f64, high: f64, show: impl Fn(f64) -> String) -> String {
    if show(low) == show(high) {
        show(high)
    } else {
        format!("{} to {}", show(low), show(high))
    }
}

fn chance(share: f64) -> String {
    if share > 0.0 && share < 0.005 {
        "under 1%".to_string()
    } else {
        percent(share)
    }
}

fn number(n: f64) -> String {
    let rounded = (n * 100.0).round() / 100.0;
    format!("{rounded}")
}

/// Lines for a report. `wanted` is the roles the nation builds, to flag XP spent on others.
pub fn describe(
    conflicts: &Conflicts,
    weights: &[GroupWeight],
    wanted: &HashSet<String>,
) -> Vec<String> {
    let mut lines = vec![
        "Where army XP for templates goes (weight = upgrade_prio * max(1 - best match, 1%), damped when updates can only fail):".to_string(),
    ];
    let mut never = 0;
    for g in weights {
        if g.weight.1 <= 0.0 {
            never += 1;
            continue;
        }
        let group = &conflicts.groups[g.group];
        let mut text = format!(
            "   {} {} ({}): upgrade_prio {}",
            range(g.pick.0, g.pick.1, chance),
            group.name,
            group.role_name(),
            range(g.prio.0, g.prio.1, number),
        );
        match g.aims.as_slice() {
            [tid] => {
                let target = conflicts.target(*tid);
                text.push_str(&format!(", aims for {}", target.name));
                match &g.best {
                    Some((name, score)) => {
                        text.push_str(&format!(", closest is {name} at {}", percent(*score)))
                    }
                    None => text.push_str(", and has no template yet"),
                }
                if let Some((rname, raw, boosted)) = &g.role_best {
                    if g.best.as_ref().is_some_and(|(bn, _)| bn != rname) {
                        text.push_str(&format!(
                            " (role-boosted: {rname} at {}, {} boosted)",
                            percent(*raw),
                            percent(*boosted)
                        ));
                    }
                }
                if g.stuck {
                    text.push_str(", damped (nothing left it can add, so its updates fail)");
                }
                if let Some(next) = &target.replace_with {
                    text.push_str(&format!(
                        ", moves on to {next} at {}",
                        percent(target.replace_at)
                    ));
                }
            }
            [] => text.push_str(", has no template switched on but still gets picked"),
            tids => {
                let names: Vec<&str> = tids
                    .iter()
                    .take(AIMS_SHOWN)
                    .map(|&t| conflicts.target(t).name.as_str())
                    .collect();
                let more = if tids.len() > AIMS_SHOWN {
                    format!(" and {} more", tids.len() - AIMS_SHOWN)
                } else {
                    String::new()
                };
                text.push_str(&format!(
                    ", aims for one of {}{more} depending on the game, closest {}",
                    names.join(", "),
                    range(g.best_range.0, g.best_range.1, percent)
                ));
            }
        }
        if !group.roles.iter().any(|r| wanted.contains(r)) {
            text.push_str(&format!(", but it doesn't build any {}", group.role_name()));
        }
        lines.push(text);
    }
    if never > 0 {
        let groups = if never == 1 { "group" } else { "groups" };
        lines.push(format!(
            "   never: {never} {groups} it may use have upgrade_prio 0 or nothing to aim for"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdx::parse_text;

    fn div(script: &str) -> Division {
        Division::new(&parse_text(script, "test", None).unwrap())
    }

    #[test]
    fn damps_only_once_nothing_can_be_added() {
        // the infantry target, without anti_tank_company unlocked
        let target = div("regiments = { infantry = 9 }
             support = { anti_tank_company = 1 demolitions_support = 1 }");
        let unlocked: HashSet<String> = ["infantry", "demolitions_support", "fireteam_support"]
            .map(String::from)
            .into();

        // Reavers can still gain infantry and demolitions_support: a success, not damped
        let reavers = div("regiments = { infantry = 5 } support = { fireteam_support = 1 }");
        assert!(!nothing_to_add(Some(&reavers), &target, Some(&unlocked)));

        // "Infantry 2275 A" has everything SKY can build of it: an update can add nothing
        let designed = div("regiments = { infantry = 9 } support = { demolitions_support = 1 }");
        assert!(nothing_to_add(Some(&designed), &target, Some(&unlocked)));

        // with every unit unlocked, a full match is never damped
        let all: HashSet<String> = target.units.keys().cloned().collect();
        assert!(!nothing_to_add(Some(&designed), &target, Some(&all)));

        // no template at all can still gain the buildable units
        assert!(!nothing_to_add(None, &target, Some(&unlocked)));

        // nothing unlocked known: every unit counts as buildable, so it can still add the AT company
        assert!(!nothing_to_add(Some(&designed), &target, None));

        // already at match 1: nothing to add
        assert!(nothing_to_add(Some(&designed), &designed, None));
    }

    #[test]
    fn fails_only_once_a_template_has_the_role() {
        let roles: IndexSet<String> = ["owbtest_stuck".to_string()].into();
        let base = div("regiments = { infantry = 9 } support = { demolitions_support = 1 }");
        let mut owned = vec![Owned::untied("Base".to_string(), base.clone())];
        // first update: no template has the role, so it makes a free copy
        assert!(!has_role_template(&owned, &roles));
        owned.push(Owned {
            name: "Infantry 2275 A".to_string(),
            division: base,
            roles: ["owbtest_stuck".to_string()].into(),
        });
        // after that, it fails
        assert!(has_role_template(&owned, &roles));
    }
}
