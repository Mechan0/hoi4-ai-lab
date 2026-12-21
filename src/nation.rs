//! Shows what one nation wants to build, what it can build, and when.

use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};

use crate::access::{describe_access, Access, MissingUnit, When};
use crate::config::Config;
use crate::conflicts::{percent, Conflicts, TargetId};
use crate::game::Game;
use crate::match_div::{clean_num, match_score, Division};
use crate::outlook::{ArmyScore, Outlook, Strategy};
use crate::pdx::{Failure, Result};
use crate::xp::{self, Owned};

const HEADINGS: &[(When, &str)] = &[
    (When::Now, "Can build at the start"),
    (When::Research, "Can build after research"),
    (When::Given, "Can build after a focus, event or decision"),
    (
        When::Unclear,
        "Can build after a decision any nation can take",
    ),
    (When::Never, "Can never build"),
];

struct TargetInfo {
    tid: TargetId,
    name: String,
    division: Division,
    when: When,
    missing: Vec<MissingUnit>,
}

struct RoleEntry {
    asked: bool,
    targets: Vec<TargetInfo>,
}

/// Templates the nation can aim for, by role. Roles a strategy asks for come first.
fn roles_of(access: &mut Access, tag: &str) -> Vec<(String, RoleEntry)> {
    let mut roles: IndexMap<String, RoleEntry> = IndexMap::new();
    for tid in access.game.conflicts.all_target_ids() {
        if !access.game.conflicts.groups[tid.0].allows(tag) || !access.can_aim_for(tid, tag) {
            continue;
        }
        let group = &access.game.conflicts.groups[tid.0];
        let role = group.role_name();
        let asked = group
            .roles
            .iter()
            .any(|name| access.game.asks_for(name, tag));
        let tname = group.targets[tid.1].name.clone();
        let tdiv = group.targets[tid.1].division.clone();
        let (when, missing) = access.template(tid, tag);

        let entry = roles.entry(role).or_insert_with(|| RoleEntry {
            asked,
            targets: Vec::new(),
        });
        entry.targets.push(TargetInfo {
            tid,
            name: tname,
            division: tdiv,
            when,
            missing,
        });
    }
    let mut list: Vec<(String, RoleEntry)> = roles.into_iter().collect();
    list.sort_by_key(|(_, e)| !e.asked);
    list
}

fn describe_targets(targets: &[TargetInfo]) -> Vec<String> {
    let mut lines = Vec::new();
    for &(when, heading) in HEADINGS {
        let found: Vec<&TargetInfo> = targets.iter().filter(|t| t.when == when).collect();
        if found.is_empty() {
            continue;
        }
        lines.push(format!("   {heading}:"));
        for item in found {
            let needed: Vec<&str> = item
                .missing
                .iter()
                .filter(|m| m.access.when == when)
                .map(|m| m.unit.as_str())
                .collect();
            let suffix = if needed.is_empty() {
                String::new()
            } else {
                format!("  (needs {})", needed.join(", "))
            };
            lines.push(format!("     {}{suffix}", item.name));
        }
    }
    lines
}

fn when_order(w: When) -> usize {
    HEADINGS
        .iter()
        .position(|&(hw, _)| hw == w)
        .unwrap_or(HEADINGS.len())
}

/// Each missing unit once, soonest first.
fn describe_missing(roles: &[(String, RoleEntry)]) -> Vec<String> {
    let mut units: IndexMap<String, MissingUnit> = IndexMap::new();
    for (_, entry) in roles {
        for t in &entry.targets {
            for item in &t.missing {
                units.insert(item.unit.clone(), item.clone());
            }
        }
    }
    let mut sorted: Vec<MissingUnit> = units.into_values().collect();
    // hardest to get first, then fewest techs away.
    sorted.sort_by(|a, b| {
        when_order(a.access.when)
            .cmp(&when_order(b.access.when))
            .then_with(|| {
                a.access
                    .count
                    .unwrap_or(0)
                    .cmp(&b.access.count.unwrap_or(0))
            })
    });
    if sorted.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        String::new(),
        "Units it does not have at the start:".to_string(),
    ];
    for item in sorted {
        lines.push(format!(
            "   {}: {}",
            item.unit,
            describe_access(&item.access)
        ));
    }
    lines
}

/// The starting division the AI would change first for this role, and its best score.
fn closest_division(conflicts: &mut Conflicts, tag: &str, targets: &[TargetInfo]) -> String {
    let mut best: Option<(String, String, f64)> = None;
    for item in conflicts.starting_divisions() {
        if item.tag.as_deref() != Some(tag) {
            continue;
        }
        let current = Division::new(&item.division);
        let dname = item.division.get("name").unwrap_or("").to_string();
        for t in targets {
            let _ = t.tid;
            let score = match_score(&current, &t.division);
            if best.as_ref().map(|(_, _, s)| score > *s).unwrap_or(true) {
                best = Some((dname.clone(), t.name.clone(), score));
            }
        }
    }
    match best {
        Some((name, target, score)) => {
            format!(
                "   Closest starting division: {name}, {} like {target}",
                percent(score)
            )
        }
        None => "   It has no starting divisions".to_string(),
    }
}

/// Where template XP goes on the first day, from its starting templates.
fn describe_xp(access: &mut Access, tag: &str, outlook: &Outlook) -> Vec<String> {
    let Some(start) = outlook.scenarios.iter().find(|s| s.name == "start") else {
        return Vec::new();
    };
    let owned: Vec<Owned> = access
        .game
        .conflicts
        .starting_divisions()
        .into_iter()
        .filter(|d| d.tag.as_deref() == Some(tag))
        .map(|d| {
            Owned::untied(
                d.division
                    .get("name")
                    .unwrap_or("")
                    .trim_matches('"')
                    .to_string(),
                Division::new(&d.division),
            )
        })
        .collect();
    let start_techs: HashSet<String> = access
        .game
        .start
        .get(tag)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    let unlocked: HashSet<String> = access
        .game
        .units
        .keys()
        .filter(|u| access.game.has_unit(u, &start_techs))
        .cloned()
        .collect();
    let wanted: HashSet<String> = start
        .ratios
        .iter()
        .filter(|(_, &v)| v > 0.0)
        .map(|(r, _)| r.clone())
        .collect();
    let conflicts = &access.game.conflicts;
    let weights = xp::weights(conflicts, tag, &start.facts, &owned, Some(&unlocked));
    let mut lines = xp::describe(conflicts, &weights, &wanted);
    lines[0] = format!(
        "At the start, {}",
        lines[0][..1].to_lowercase() + &lines[0][1..]
    );
    lines
}

fn signed(value: f64) -> String {
    let v = clean_num(value);
    if v > 0.0 {
        format!("+{v}")
    } else {
        format!("{v}")
    }
}

fn describe_ratios(outlook: &Outlook, usable: &HashSet<String>) -> Vec<String> {
    let mut role_set = IndexSet::new();
    for sc in &outlook.scenarios {
        for role in sc.ratios.keys() {
            role_set.insert(role.clone());
        }
    }
    let wanted = |sc_idx: usize, role: &str| -> f64 {
        outlook.scenarios[sc_idx]
            .ratios
            .get(role)
            .copied()
            .unwrap_or(0.0)
            .max(0.0)
    };

    // how much each scenario wants of every role put together.
    let totals: Vec<f64> = (0..outlook.scenarios.len())
        .map(|i| role_set.iter().map(|r| wanted(i, r)).sum())
        .collect();

    // the most any scenario wants of a role.
    let biggest = |role: &str| -> f64 {
        (0..outlook.scenarios.len())
            .map(|i| wanted(i, role))
            .fold(f64::NEG_INFINITY, f64::max)
    };

    let mut shown: Vec<String> = role_set.into_iter().filter(|r| biggest(r) > 0.0).collect();
    shown.sort_by(|a, b| biggest(b).total_cmp(&biggest(a)));

    let widths: Vec<usize> = outlook
        .scenarios
        .iter()
        .map(|s| s.name.len().max(10) + 2)
        .collect();

    let row = |name: &str, cells: &[String]| -> String {
        let mut text = format!("   {name:<24}");
        for (i, cell) in cells.iter().enumerate() {
            text.push_str(&format!("{cell:>width$}", width = widths[i]));
        }
        text
    };

    let names: Vec<String> = outlook.scenarios.iter().map(|s| s.name.clone()).collect();
    let mut lines = vec![
        "Role ratios, and the share of the army that gives:".to_string(),
        row("", &names),
    ];

    for role in shown {
        let shares: Vec<String> = (0..outlook.scenarios.len())
            .map(|i| {
                let val = wanted(i, &role);
                if val > 0.0 && totals[i] > 0.0 {
                    format!("{} ({})", clean_num(val), percent(val / totals[i]))
                } else {
                    "-".to_string()
                }
            })
            .collect();
        let warning = if usable.contains(&role) {
            ""
        } else {
            "   no template it can use"
        };
        lines.push(format!("{}{warning}", row(&role, &shares)));
    }
    lines
}

fn effect_of(s: &Strategy) -> String {
    let suffix = if s.kind == "build_army" {
        " build_army"
    } else {
        ""
    };
    format!("{}{suffix}", signed(s.value))
}

fn by_role<F: Fn(&Strategy) -> String>(strategies: &[Strategy], note: F) -> Vec<String> {
    let mut roles: IndexMap<String, Vec<String>> = IndexMap::new();
    for s in strategies {
        roles.entry(s.role.clone()).or_default().push(format!(
            "{} {}{}",
            effect_of(s),
            s.name,
            note(s)
        ));
    }
    let mut lines = Vec::new();
    for (role, effects) in roles {
        lines.push(format!("   {role}"));
        for effect in effects {
            lines.push(format!("     {effect}"));
        }
    }
    lines
}

/// Which strategies make up the ratios, and which ones could still change them.
fn describe_sources(outlook: &Outlook) -> Vec<String> {
    let mut active = Vec::new();
    let mut active_ids = HashSet::new();
    for sc in &outlook.scenarios {
        for s in &sc.active {
            if active_ids.insert(s.id) {
                active.push(s.clone());
            }
        }
    }

    let mut maybe = Vec::new();
    let mut maybe_ids = HashSet::new();
    for sc in &outlook.scenarios {
        for s in &sc.maybe {
            if !active_ids.contains(&s.id) && maybe_ids.insert(s.id) {
                maybe.push(s.clone());
            }
        }
    }

    let when = |s: &Strategy| -> String {
        let names: Vec<&str> = outlook
            .scenarios
            .iter()
            .filter(|sc| sc.active.iter().any(|a| a.id == s.id))
            .map(|sc| sc.name.as_str())
            .collect();
        if names.len() == outlook.scenarios.len() {
            String::new()
        } else {
            format!(", only in {}", names.join(", "))
        }
    };

    let mut brakes = IndexSet::new();
    let mut changes = Vec::new();
    for s in maybe {
        if s.kind == "build_army" && s.value < 0.0 {
            brakes.insert(s.name);
        } else {
            changes.push(s);
        }
    }

    let mut lines = vec![String::new(), "Where the ratios come from:".to_string()];
    lines.extend(by_role(&active, when));
    if !changes.is_empty() {
        lines.push(String::new());
        lines.push("May change the ratios, depending on the game:".to_string());
        lines.extend(by_role(&changes, |s| {
            if s.unsure {
                ", if its \"allowed\" is met".to_string()
            } else {
                String::new()
            }
        }));
    }
    if !brakes.is_empty() {
        let list: Vec<String> = brakes.into_iter().collect();
        lines.push(String::new());
        lines.push(format!("May stop it building: {}", list.join(", ")));
    }
    lines
}

/// build_army asks for a role directly, so it has no share of its own.
fn describe_requests(outlook: &Outlook) -> Vec<String> {
    let Some(first) = outlook.scenarios.first() else {
        return Vec::new();
    };
    let mut requests: IndexMap<String, f64> = IndexMap::new();
    for s in &first.active {
        if s.kind == "build_army" {
            *requests.entry(s.role.clone()).or_insert(0.0) += s.value;
        }
    }
    let wanted: Vec<String> = requests
        .into_iter()
        .filter(|(_, v)| *v > 0.0)
        .map(|(role, v)| format!("{role} {}", signed(v)))
        .collect();
    if wanted.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "   Also asked for with build_army at the start, not counted above: {}",
            wanted.join(", ")
        )]
    }
}

fn describe_scores(scores: &[ArmyScore]) -> Vec<String> {
    if scores.is_empty() {
        return vec!["Army type scores: it can't pick any".to_string()];
    }
    let mut lines = vec!["Army type scores (the highest wins, and it needs 20):".to_string()];
    for s in scores {
        let lo = clean_num(s.low);
        let hi = clean_num(s.high);
        let range = if lo == hi {
            format!("{lo}")
        } else {
            format!("{lo} to {hi}")
        };
        lines.push(format!("   {}: {range}", s.focus));
    }
    lines
}

pub fn nation(tag: &str) -> Result<Vec<String>> {
    let config = Config::load()?;
    let conflicts = Conflicts::load(&config.focuses())?;
    let game = Game::new(conflicts);
    if !game.start.contains_key(tag) {
        return Err(Failure(format!(
            "{tag} is not a nation that owns land at the start"
        )));
    }

    let mut access = Access::new(game);
    let outlook = Outlook::build(&mut access, &config.armies, tag)?;
    let roles = roles_of(&mut access, tag);

    let mut asked = Vec::new();
    let mut unasked = Vec::new();
    let mut role_names = HashSet::new();
    for (role, entry) in roles {
        role_names.insert(role.clone());
        if entry.asked {
            asked.push((role, entry));
        } else {
            unasked.push(role);
        }
    }

    // every role in a group the nation has a template for.
    let mut usable = HashSet::new();
    for group in &access.game.conflicts.groups {
        if role_names.contains(&group.role_name()) {
            for r in &group.roles {
                usable.insert(r.clone());
            }
        }
    }

    let mut lines = vec![
        format!("{tag}: what the AI wants, and what it can really build"),
        String::new(),
    ];
    lines.extend(describe_ratios(&outlook, &usable));
    lines.extend(describe_requests(&outlook));
    lines.push(String::new());
    lines.extend(describe_scores(outlook.army_scores()));
    lines.extend(describe_sources(&outlook));
    lines.push(String::new());
    lines.extend(describe_xp(&mut access, tag, &outlook));

    for (role, entry) in &asked {
        lines.push(String::new());
        lines.push(format!("{role} role"));
        lines.push(closest_division(
            &mut access.game.conflicts,
            tag,
            &entry.targets,
        ));
        lines.extend(describe_targets(&entry.targets));
    }
    lines.extend(describe_missing(&asked));
    lines.push(String::new());
    let unasked_str = if unasked.is_empty() {
        "none".to_string()
    } else {
        unasked.join(", ")
    };
    lines.push(format!(
        "Has templates for, but no strategy asks for: {unasked_str}"
    ));
    Ok(lines)
}
