//! Which templates each nation trains for each role, read from a test's saves, and how well
//! they match that role's targets. It flags orders where a template the nation already has
//! matches the role better, and whether it could build that one.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use rayon::prelude::*;

use crate::conflicts::{AimAt, Conflicts, TargetId};
use crate::logic::Condition;
use crate::match_div::{match_score, Division};
use crate::pdx::Result;
use crate::report::Report;
use crate::run::RunInfo;
use crate::save::{each_save, SavedNation, SavedTemplate};

/// One template trained for one role, followed through a run's saves.
struct Order {
    first: String,
    last: String,
    saves: usize,
    name: String,
    role: String,
    /// Its best match against the role's targets, without and with the role boost.
    score: f64,
    boosted: f64,
    target: String,
    /// The template the nation has that matches the role best, if not this one.
    better: Option<Better>,
}

struct Better {
    name: String,
    score: f64,
    boosted: f64,
    /// Units in it the nation can't put in a template yet.
    locked: Vec<String>,
}

/// The best match of a division against some targets, and the target it's against.
fn best(division: &Division, ids: &[TargetId], conflicts: &Conflicts) -> (f64, String) {
    ids.iter()
        .map(|&id| {
            let t = conflicts.target(id);
            (match_score(division, &t.division), t.name.clone())
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or((0.0, String::new()))
}

/// What every group with this role aims for, given the nation's facts. A group whose aim depends
/// on something the save doesn't settle counts with each target it may aim for.
fn aimed_for(
    conflicts: &Conflicts,
    tag: &str,
    role: &str,
    facts: &crate::logic::Condition,
) -> Vec<TargetId> {
    let mut out = Vec::new();
    for (gi, group) in conflicts.groups.iter().enumerate() {
        if !group.roles.contains(role) || !group.allows(tag) {
            continue;
        }
        match conflicts.aim_in(gi, facts) {
            AimAt::One(tid) => out.push(tid),
            AimAt::OneOf(tids) => out.extend(tids),
            _ => {}
        }
    }
    out
}

/// Roles each template is tied to: the role it was made for, and every role it's trained for.
fn ties(nation: &SavedNation) -> HashMap<i64, HashSet<String>> {
    let mut out: HashMap<i64, HashSet<String>> = HashMap::new();
    for t in &nation.templates {
        if let Some(r) = &t.role {
            out.entry(t.id).or_default().insert(r.clone());
        }
    }
    for o in &nation.training {
        if let Some(t) = &o.template {
            out.entry(t.id).or_default().insert(o.role.clone());
        }
    }
    out
}

fn units_of(t: &SavedTemplate) -> impl Iterator<Item = &String> {
    t.division.regiments.keys().chain(t.division.support.keys())
}

fn pct(n: f64) -> String {
    format!("{:.0}%", n * 100.0)
}

pub fn roles(runs: &[RunInfo], tag: Option<&str>) -> Result<Vec<String>> {
    let mut report = Report::load()?;
    let boost = crate::defines::Defines::get().num("NAI.DIVISION_MATCH_ROLE_BOOST_FACTOR");
    let mut out = vec![format!(
        "Matches are against what each group with that role aims for in that save, worked out from \
         the nation's techs, flags and date in it, as the -> row of imgui show ai_templates shows. In brackets: with the role boost (DIVISION_MATCH_ROLE_BOOST_FACTOR = {boost}), which the \
         game gives a template tied to the role when it looks for the closest one."
    )];

    for run in runs {
        out.push(String::new());
        out.push(format!("Run {} ({} saves)", run.run, run.saves.len()));
        let mut orders: IndexMap<(String, String, String), Order> = IndexMap::new();
        let mut no_target: IndexMap<(String, String), usize> = IndexMap::new();
        let mut lowest: Option<(f64, String)> = None;
        let mut every = Vec::new();

        each_save(&run.saves, None, |_, save| {
            let nations: Vec<(&SavedNation, Condition)> = save
                .nations
                .values()
                .filter(|n| !tag.is_some_and(|t| t != n.tag) && !n.training.is_empty())
                .map(|n| (n, report.facts_for(n, &save)))
                .collect();
            let conflicts = &report.access.game.conflicts;
            let aims: Vec<Vec<Vec<TargetId>>> = nations
                .par_iter()
                .map(|(nation, facts)| {
                    nation
                        .training
                        .iter()
                        .map(|order| aimed_for(conflicts, &nation.tag, &order.role, facts))
                        .collect()
                })
                .collect();
            for ((nation, _), aims) in nations.into_iter().zip(aims) {
                let tied = ties(nation);
                for (order, role_targets) in nation.training.iter().zip(aims) {
                    if role_targets.is_empty() {
                        *no_target
                            .entry((nation.tag.clone(), order.role.clone()))
                            .or_default() += 1;
                        continue;
                    }
                    let Some(template) = &order.template else {
                        continue;
                    };
                    let boosted_of = |t: &SavedTemplate, s: f64| {
                        if tied.get(&t.id).is_some_and(|r| r.contains(&order.role)) {
                            s * boost
                        } else {
                            s
                        }
                    };
                    let (score, target) = best(&template.division, &role_targets, conflicts);
                    let boosted = boosted_of(template, score);
                    let better = nation
                        .templates
                        .iter()
                        .filter(|t| t.id != template.id)
                        .map(|t| {
                            let s = best(&t.division, &role_targets, conflicts).0;
                            (t, s, boosted_of(t, s))
                        })
                        .filter(|(_, s, _)| *s > score)
                        .max_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(t, s, b)| Better {
                            name: t.name.clone(),
                            score: s,
                            boosted: b,
                            locked: if nation.unlocked.is_empty() {
                                Vec::new()
                            } else {
                                units_of(t)
                                    .filter(|u| !nation.unlocked.contains(*u))
                                    .cloned()
                                    .collect()
                            },
                        });
                    if lowest.as_ref().is_none_or(|(s, _)| score < *s) {
                        lowest = Some((
                            score,
                            format!("{} {} for {}", nation.tag, order.name, order.role),
                        ));
                    }
                    if tag.is_some() {
                        every.push(format!(
                            "   {} {} x{} for {}: {} ({}) like {}",
                            save.date,
                            order.name,
                            order.amount,
                            order.role,
                            pct(score),
                            pct(boosted),
                            target
                        ));
                    }
                    let key = (
                        nation.tag.clone(),
                        order.template_id.clone(),
                        order.role.clone(),
                    );
                    let entry = orders.entry(key).or_insert_with(|| Order {
                        first: save.date.clone(),
                        last: save.date.clone(),
                        saves: 0,
                        name: order.name.clone(),
                        role: order.role.clone(),
                        score,
                        boosted,
                        target: target.clone(),
                        better: None,
                    });
                    entry.last = save.date.clone();
                    entry.saves += 1;
                    entry.score = score;
                    entry.boosted = boosted;
                    entry.target = target;
                    entry.better = better;
                }
            }
            Ok(())
        })?;

        let total = orders.len();
        let worse: Vec<_> = orders.iter().filter(|(_, o)| o.better.is_some()).collect();
        out.push(format!(
            "{total} templates trained for a role; for {} of them the nation had a template that matches the role better:",
            worse.len()
        ));
        for ((nation, _, _), o) in &worse {
            let b = o.better.as_ref().unwrap();
            let can = if b.locked.is_empty() {
                "it can build that one".to_string()
            } else {
                format!("it can't build that one yet: no {}", b.locked.join(", "))
            };
            let when = if o.first == o.last {
                o.first.clone()
            } else {
                format!("{} to {}, {} saves", o.first, o.last, o.saves)
            };
            out.push(format!(
                "   {nation}: {} for {}, {} ({}) like {}. {} matches {} ({}); {can}. ({when})",
                o.name,
                o.role,
                pct(o.score),
                pct(o.boosted),
                o.target,
                b.name,
                pct(b.score),
                pct(b.boosted)
            ));
        }
        if let Some((s, what)) = lowest {
            out.push(format!(
                "Lowest match trained for a role: {} ({what})",
                pct(s)
            ));
        }
        if !no_target.is_empty() {
            let list: Vec<String> = no_target
                .iter()
                .map(|((n, r), c)| format!("{n} {r} ({c})"))
                .collect();
            out.push(format!(
                "Trained for a role none of whose groups aims for anything in that save, so not matched: {}",
                list.join(", ")
            ));
        }
        if !every.is_empty() {
            out.push("Every order, save by save:".into());
            out.extend(every);
        }
    }
    Ok(out)
}
