//! Where each nation got to in the template chains during a test run: the chain step its
//! divisions are on in each save, side chains that got ahead of infantry, steps that went back,
//! divisions on no chain step, and the monthly budget inputs and chain triggers from game.log.

use std::collections::HashMap;

use indexmap::IndexMap;

use crate::chain_gen::{expand, install, load, Chain};
use crate::conflicts::{percent, Conflicts};
use crate::decisions::{log_of, read_months, MonthEntry};
use crate::match_div::match_score;
use crate::pdx::{Failure, Result};
use crate::run::RunInfo;
use crate::save::each_save;

/// Below this, a fielded template isn't really on the chain step it is closest to.
pub(crate) const ON_STEP: f64 = 0.5;
/// Nations shown in full when no nation is asked for.
const NATIONS_SHOWN: usize = 25;

/// Where a chain target sits.
pub(crate) struct Place {
    chain: usize,
    pub(crate) step: usize,
}

/// What a nation fields in one save.
#[derive(Default)]
struct Fielded {
    /// chain -> step -> divisions
    steps: IndexMap<usize, IndexMap<usize, usize>>,
    /// group of a template outside the chains -> divisions
    other: IndexMap<String, usize>,
    /// templates on no chain step
    weak: Vec<String>,
    total: usize,
    /// every template the nation has, by id, used or not
    ids: HashMap<i64, Tpl>,
}

/// One of a nation's templates in one save.
struct Tpl {
    name: String,
    /// its chain and step, when it's on one
    place: Option<(usize, usize)>,
    divisions: usize,
    /// its battalions and support companies, to see edits under the same id
    makeup: String,
}

/// How a nation's templates changed between saves, followed by id.
#[derive(Default)]
struct Changes {
    /// a template edited onto a later step of its chain
    upgraded: Vec<String>,
    /// a template edited back onto an earlier step
    reverted: Vec<String>,
    /// a new template for a later step, while an older one keeps the divisions
    new_instead: Vec<String>,
    /// the furthest step's divisions gone, with no template edited back
    lost: Vec<String>,
    /// templates whose battalions or support changed under the same id, on a chain or not
    edited: usize,
}

impl Fielded {
    /// The furthest step of a chain with divisions on it.
    fn top(&self, chain: usize) -> Option<usize> {
        self.steps.get(&chain).and_then(|s| s.keys().max().copied())
    }
}

/// Chain targets shared by progress and compare.
pub(crate) fn targets(chains: &[Chain]) -> Result<(Conflicts, HashMap<String, Place>)> {
    let config = crate::config::Config::load()?;
    let mut conflicts = Conflicts::load(&config.focuses())?;
    let mut places: HashMap<String, Place> = HashMap::new();
    for (ci, chain) in chains.iter().enumerate() {
        let made = expand(chain);
        for m in &made {
            places.insert(
                m.name.clone(),
                Place {
                    chain: ci,
                    step: m.step,
                },
            );
        }
        install(&mut conflicts, chain, &made);
    }

    Ok((conflicts, places))
}

/// For `progress`: each run of a test, nation by nation.
pub fn progress(runs: &[RunInfo], tag: Option<&str>) -> Result<Vec<String>> {
    let chains = load()?;
    if chains.is_empty() {
        return Err(Failure(
            "there are no chains in templates/config/ai_chains.txt".into(),
        ));
    }
    let (mut conflicts, places) = targets(&chains)?;
    let mut out = Vec::new();
    for run in runs {
        out.push(format!("Run {} ({} saves)", run.run, run.saves.len()));
        let mut history: IndexMap<String, Vec<(String, Fielded)>> = IndexMap::new();
        each_save(&run.saves, None, |_, save| {
            for nation in save.armies() {
                if tag.is_some_and(|t| t != nation.tag) {
                    continue;
                }
                let targets = conflicts.targets_for(Some(&nation.tag));
                let mut f = Fielded::default();
                let used: HashMap<i64, usize> =
                    nation.divisions.iter().map(|(t, n)| (t.id, *n)).collect();
                for template in &nation.templates {
                    let best = targets
                        .iter()
                        .map(|&id| {
                            (
                                match_score(&template.division, &conflicts.target(id).division),
                                id,
                            )
                        })
                        .max_by(|a, b| a.0.total_cmp(&b.0));
                    let place = best
                        .filter(|(s, _)| *s >= ON_STEP)
                        .and_then(|(_, id)| places.get(&conflicts.target(id).name))
                        .map(|p| (p.chain, p.step));
                    f.ids.insert(
                        template.id,
                        Tpl {
                            name: template.name.clone(),
                            place,
                            divisions: used.get(&template.id).copied().unwrap_or(0),
                            makeup: format!(
                                "{:?} {:?}",
                                template.division.regiments, template.division.support
                            ),
                        },
                    );
                }
                for (template, count) in &nation.divisions {
                    f.total += count;
                    let mut best: Option<(f64, (usize, usize))> = None;
                    for &id in &targets {
                        let score = match_score(&template.division, &conflicts.target(id).division);
                        if best.map_or(true, |(b, _)| score > b) {
                            best = Some((score, id));
                        }
                    }
                    let Some((score, id)) = best else {
                        f.weak
                            .push(format!("{} x{count}: matches nothing", template.name));
                        continue;
                    };
                    let target = conflicts.target(id);
                    match places.get(&target.name) {
                        Some(p) if score >= ON_STEP => {
                            *f.steps
                                .entry(p.chain)
                                .or_default()
                                .entry(p.step)
                                .or_insert(0) += count;
                        }
                        Some(_) => f.weak.push(format!(
                            "{} x{count}: {} to {}",
                            template.name,
                            percent(score),
                            target.name
                        )),
                        None => {
                            *f.other
                                .entry(conflicts.groups[id.0].name.clone())
                                .or_insert(0) += count;
                        }
                    }
                }
                history
                    .entry(nation.tag.clone())
                    .or_default()
                    .push((save.date.clone(), f));
            }
            Ok(())
        })?;
        let months = read_months(&log_of(&run.saves));
        out.extend(wants_measured(&months));
        out.push(String::new());

        let mut tags: Vec<&String> = history.keys().collect();
        tags.sort_by_key(|t| std::cmp::Reverse(history[*t].last().map_or(0, |(_, f)| f.total)));
        let mut ahead_total = 0;
        let mut revert_total = 0;
        let mut lost_total = 0;
        let (mut upgraded_total, mut new_total, mut edited_total) = (0, 0, 0);
        let mut shown = Vec::new();
        for (i, t) in tags.iter().enumerate() {
            let saves = &history[*t];
            let ahead = ahead_of(&chains, saves);
            let changes = changes(&chains, saves);
            ahead_total += usize::from(!ahead.is_empty());
            revert_total += usize::from(!changes.reverted.is_empty());
            lost_total += usize::from(!changes.lost.is_empty());
            upgraded_total += changes.upgraded.len();
            new_total += changes.new_instead.len();
            edited_total += changes.edited;
            let notable = !ahead.is_empty() || !changes.reverted.is_empty();
            if tag.is_none() && i >= NATIONS_SHOWN && !notable {
                continue;
            }
            shown.extend(nation_lines(
                &chains,
                t,
                saves,
                months.get(*t),
                &ahead,
                &changes,
                tag.is_some(),
            ));
        }
        out.push(format!(
            "{} nations with an army: {} have a side chain ahead of what infantry fields, {} edited a template back a step, {} lost their furthest step's divisions",
            tags.len(),
            ahead_total,
            revert_total,
            lost_total
        ));
        out.push(format!(
            "Templates moving up a chain: {upgraded_total} edited in place, {new_total} made new while an older one kept the divisions. {edited_total} templates were edited at all (same id, other battalions or support)"
        ));
        out.push(String::new());
        out.extend(shown);
        out.push(String::new());
    }
    Ok(out)
}

/// Whether `ai_wants_divisions` read as a variable gave real numbers.
fn wants_measured(months: &IndexMap<String, Vec<MonthEntry>>) -> Vec<String> {
    let values: Vec<f64> = months
        .values()
        .filter_map(|m| m.iter().rev().find_map(|e| e.chain.as_ref()))
        .filter_map(|c| c.get("wants").copied())
        .collect();
    if values.is_empty() {
        return vec![
            "   No AI_CHAIN lines in game.log: logging was off (ai_logging.1), or the run predates them".into(),
        ];
    }
    let above = values.iter().filter(|v| **v > 0.0).count();
    let min = values.iter().cloned().fold(f64::MAX, f64::min);
    let max = values.iter().cloned().fold(f64::MIN, f64::max);
    let verdict = if above == 0 {
        "always 0, so reading it as a variable doesn't work"
    } else {
        "real numbers, so the budget can read it directly"
    };
    vec![format!(
        "   ai_wants_divisions read as a variable: {} nations, {above} above 0, from {min} to {max}: {verdict}",
        values.len()
    )]
}

fn step_label(chains: &[Chain], chain: usize, step: usize) -> String {
    format!(
        "{} {}",
        chains[chain].name,
        chains[chain].step_names()[step]
    )
}

/// Side chains fielding a step whose `after` gate names a step the other chain doesn't field yet.
fn ahead_of(chains: &[Chain], saves: &[(String, Fielded)]) -> Vec<String> {
    let mut out = Vec::new();
    for (date, f) in saves {
        for (&ci, _) in &f.steps {
            let Some(top) = f.top(ci) else { continue };
            for s in 0..=top {
                for (other, step) in chains[ci].waits_for(s) {
                    let Some(oi) = chains.iter().position(|c| &c.name == other) else {
                        continue;
                    };
                    let Some(needed) = chains[oi].step_names().iter().position(|n| n == step)
                    else {
                        continue;
                    };
                    // a nation whose line divisions are in a group of its own fields none of the
                    // other chain at all, which says nothing about the gate.
                    let Some(has) = f.top(oi) else { continue };
                    if has < needed {
                        out.push(format!(
                            "{date}: {} fielded, but it waits for {other} {step}, and {other} fields {}",
                            step_label(chains, ci, top),
                            chains[oi].step_names()[has]
                        ));
                    }
                }
            }
        }
    }
    out.dedup();
    out
}

/// Chains whose furthest fielded step went back between saves.
/// Template changes between each pair of saves, by id: edits up or back a chain, new templates
/// made for a later step while an older one keeps the divisions, and the furthest step's
/// divisions going without any template edited back (destroyed, merged or moved).
fn changes(chains: &[Chain], saves: &[(String, Fielded)]) -> Changes {
    let mut out = Changes::default();
    for pair in saves.windows(2) {
        let ((d1, a), (d2, b)) = (&pair[0], &pair[1]);
        let mut reverted_chains = Vec::new();
        for (id, now) in &b.ids {
            if a.ids.get(id).is_some_and(|old| old.makeup != now.makeup) {
                out.edited += 1;
            }
            let Some((ci, step)) = now.place else {
                continue;
            };
            match a.ids.get(id).and_then(|old| old.place.map(|p| (old, p))) {
                Some((_, (oc, os))) if oc == ci && step > os => out.upgraded.push(format!(
                    "{} {}: {} -> {} ({d1} to {d2})",
                    chains[ci].name,
                    now.name,
                    chains[ci].step_names()[os],
                    chains[ci].step_names()[step]
                )),
                Some((_, (oc, os))) if oc == ci && step < os => {
                    reverted_chains.push(ci);
                    out.reverted.push(format!(
                        "{} {}: {} -> {} ({d1} to {d2})",
                        chains[ci].name,
                        now.name,
                        chains[ci].step_names()[os],
                        chains[ci].step_names()[step]
                    ));
                }
                Some(_) => {}
                None if !a.ids.contains_key(id) => {
                    // new: does an older template on an earlier step of the chain keep more divisions?
                    let keeper = b
                        .ids
                        .values()
                        .filter(|o| o.place.is_some_and(|(c, s)| c == ci && s < step))
                        .max_by_key(|o| o.divisions);
                    if let Some(k) = keeper.filter(|k| k.divisions > now.divisions) {
                        out.new_instead.push(format!(
                            "{} {} ({}, {} divisions) while {} ({}) keeps {} ({d1} to {d2})",
                            chains[ci].name,
                            now.name,
                            chains[ci].step_names()[step],
                            now.divisions,
                            k.name,
                            k.place.map_or("?", |(_, s)| chains[ci].step_names()[s]),
                            k.divisions
                        ));
                    }
                }
                None => {}
            }
        }
        for &ci in a.steps.keys() {
            if let (Some(x), Some(y)) = (a.top(ci), b.top(ci)) {
                if y < x && !reverted_chains.contains(&ci) {
                    out.lost.push(format!(
                        "{} {} -> {} ({d1} to {d2}), no template edited back",
                        chains[ci].name,
                        chains[ci].step_names()[x],
                        chains[ci].step_names()[y]
                    ));
                }
            }
        }
    }
    out
}

/// The first month a 0/1 value of the AI_CHAIN line was 1.
fn since(months: &[MonthEntry], key: &str) -> String {
    months
        .iter()
        .find(|m| m.chain.as_ref().and_then(|c| c.get(key)).copied() == Some(1.0))
        .map_or("never".to_string(), |m| format!("since {}", m.date))
}

fn nation_lines(
    chains: &[Chain],
    tag: &str,
    saves: &[(String, Fielded)],
    months: Option<&Vec<MonthEntry>>,
    ahead: &[String],
    changes: &Changes,
    every_save: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let summary = |f: &Fielded| {
        let mut parts: Vec<String> = f
            .steps
            .iter()
            .map(|(&ci, steps)| {
                let mut by_step: Vec<(&usize, &usize)> = steps.iter().collect();
                by_step.sort();
                let list: Vec<String> = by_step
                    .iter()
                    .map(|(s, n)| format!("{} {n}", chains[ci].step_names()[**s]))
                    .collect();
                format!("{} {}", chains[ci].name, list.join(", "))
            })
            .collect();
        if !f.other.is_empty() {
            let list: Vec<String> = f.other.iter().map(|(g, n)| format!("{g} {n}")).collect();
            parts.push(format!("not chains: {}", list.join(", ")));
        }
        parts.join(" | ")
    };
    let Some((date, last)) = saves.last() else {
        return out;
    };
    out.push(format!(
        "{tag} {} divisions ({date}): {}",
        last.total,
        summary(last)
    ));
    if every_save {
        for (d, f) in &saves[..saves.len() - 1] {
            out.push(format!("   {d}: {} divisions: {}", f.total, summary(f)));
        }
    }
    if let Some(months) = months {
        if let Some(c) = months.iter().rev().find_map(|m| m.chain.as_ref()) {
            let get = |k: &str| c.get(k).copied().unwrap_or(0.0);
            out.push(format!(
                "   log: wants {} divisions, has {}, manpower up to {}k; infantry upgrade allowed {}, full support {}",
                get("wants"),
                get("divisions"),
                get("manpower_max_k"),
                since(months, "ready_upgrade"),
                since(months, "full_support")
            ));
        }
    }
    for a in ahead {
        out.push(format!("   ahead: {a}"));
    }
    for c in &changes.reverted {
        out.push(format!("   edited back: {c}"));
    }
    for c in &changes.lost {
        out.push(format!("   furthest step's divisions gone: {c}"));
    }
    for c in changes
        .upgraded
        .iter()
        .take(if every_save { usize::MAX } else { 3 })
    {
        out.push(format!("   upgraded in place: {c}"));
    }
    for c in changes
        .new_instead
        .iter()
        .take(if every_save { usize::MAX } else { 3 })
    {
        out.push(format!("   new template instead: {c}"));
    }
    for w in last.weak.iter().take(5) {
        out.push(format!("   on no chain step: {w}"));
    }
    out
}
