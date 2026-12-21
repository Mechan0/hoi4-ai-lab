//! Compare armies at matching calendar months across test runs.

use crate::conflicts::Conflicts;
use crate::pdx::{Failure, Result};
use crate::progress::{Place, ON_STEP};
use crate::run::runs_in;
use crate::save::{each_save, Save, SavedNation};
use crate::version::version_name;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

type Sample = [f64; 31];

/// Current worktree definitions shared by both sides.
struct Model {
    field: crate::field::Model,
    conflicts: Conflicts,
    places: HashMap<String, Place>,
    types: HashMap<&'static str, &'static str>,
}
type Month = (u32, u32);
const LABELS: [&str; 31] = [
    "divisions",
    "battalions",
    "supports",
    "training",
    "wanted",
    "owned mils",
    "manpower",
    "staffed %",
    "est gear %",
    "on chain %",
    "past start %",
    "owned states",
    "owned civs",
    "healthy civs",
    "healthy mils",
    "active mils",
    "construction",
    "building civs",
    "building mils",
    "state pop",
    "state avail",
    "stock items",
    "foreign stock",
    "est soft",
    "est hard",
    "est defense",
    "est break",
    "avg org",
    "avg armor",
    "avg piercing",
    "avg hardness %",
];

/// Only landholding offshoots count toward fragmentation.
fn origin(n: &SavedNation) -> &str {
    n.original_tag.as_deref().unwrap_or(&n.tag)
}

/// Distinguish a war inside a split from a continuing territorial division.
pub(crate) fn context(
    save: &Save,
    n: &SavedNation,
    key: Month,
    detail: bool,
    run: usize,
    last_war: Option<Month>,
) -> String {
    let mut group = vec![n];
    for other in save.nations.values() {
        if other.tag != n.tag && origin(other) == origin(n) && other.economy.assets.states > 0. {
            group.push(other);
        }
    }
    let mut labels = Vec::new();
    if n.capitulated {
        labels.push("capitulated");
    }
    if n.economy.assets.states == 0. {
        labels.push("no owned states");
    }
    if group.len() > 1 {
        if group.iter().any(|t| {
            t.opponents
                .iter()
                .any(|(enemy, _)| group.iter().any(|m| &m.tag == enemy))
        }) {
            labels.push("civil war");
        } else {
            labels.push("shared origin / split");
        }
    }
    let mut sides = BTreeSet::new();
    for (enemy, side) in &n.opponents {
        if !group.iter().any(|m| &m.tag == enemy) {
            sides.insert(match side {
                Some(true) => "offensive",
                Some(false) => "defensive",
                None => "war",
            });
        }
    }
    labels.extend(sides);
    if n.opponents.is_empty() {
        let elapsed = last_war.and_then(|(y, m)| (key.0 * 12 + key.1).checked_sub(y * 12 + m));
        labels.push(match elapsed {
            Some(1..=3) => "last observed war within 3 months",
            Some(4..=6) => "last observed war 4-6 months ago",
            Some(7..=12) => "last observed war 7-12 months ago",
            _ => "no recorded war",
        });
    }
    if n.last_surrender
        .as_deref()
        .and_then(month)
        .is_some_and(|(y, m)| {
            let now = key.0 * 12 + key.1;
            (y * 12 + m..=y * 12 + m + 12).contains(&now)
        })
    {
        labels.push("recent surrender");
    }
    let label = labels.join(" + ");
    if detail {
        let foes = n
            .opponents
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "  {} run {run} {}-{:02} | {label} | opponents [{}] | last surrender {}",
            n.tag,
            key.0,
            key.1,
            foes,
            n.last_surrender.as_deref().unwrap_or("unknown")
        );
        if group.len() > 1 {
            let tags = group
                .iter()
                .map(|m| m.tag.as_str())
                .collect::<Vec<_>>()
                .join(",");
            println!("    Shared origin [{tags}] combined: {} divisions, {} civ, {} mil, {} deployed manpower",group.iter().map(|m|m.size()).sum::<usize>(),group.iter().map(|m|m.economy.assets.civ).sum::<f64>(),group.iter().map(|m|m.factories).sum::<f64>(),group.iter().map(|m|m.readiness.men).sum::<f64>());
        }
    }
    label
}

/// One sample per nation per run.
#[derive(Default)]
struct Point {
    runs: usize,
    nations: BTreeMap<String, BTreeMap<String, Vec<Sample>>>,
}

/// Count deployed designs regardless of their equipment level.
fn measure(n: &SavedNation, model: &mut Model) -> Sample {
    let e = &n.economy;
    let a = &e.assets;
    let stats = model.field.estimate(n, 3);
    let mut row = [
        n.size() as f64,
        0.,
        0.,
        n.training.iter().map(|t| t.amount).sum::<usize>() as f64,
        n.wanted,
        n.factories,
        n.readiness.men,
        100. * n.readiness.men / n.readiness.required,
        100. * n.readiness.gear / n.readiness.need,
        0.,
        0.,
        a.states,
        a.civ,
        a.healthy_civ,
        a.healthy_mil,
        e.active_mils,
        e.construction,
        e.building_civs,
        e.building_mils,
        a.population,
        a.available,
        e.stock,
        e.foreign,
        stats.map_or(f64::NAN, |p| p.soft),
        stats.map_or(f64::NAN, |p| p.hard),
        stats.map_or(f64::NAN, |p| p.defense),
        stats.map_or(f64::NAN, |p| p.breakthrough),
        stats.map_or(f64::NAN, |p| p.org),
        stats.map_or(f64::NAN, |p| p.armor),
        stats.map_or(f64::NAN, |p| p.piercing),
        stats.map_or(f64::NAN, |p| 100. * p.hardness),
    ];
    let targets = model.conflicts.targets_for(Some(&n.tag));
    for (t, count) in &n.divisions {
        let mut best = None;
        for &id in &targets {
            let target = model.conflicts.target(id);
            let score = crate::match_div::match_score(&t.division, &target.division);
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, &target.name));
            }
        }
        if let Some(place) = best
            .filter(|(s, _)| *s >= ON_STEP)
            .and_then(|(_, name)| model.places.get(name))
        {
            row[9] += *count as f64;
            if place.step > 0 {
                row[10] += *count as f64;
            }
        }
        row[1] += t.division.regiments.values().sum::<f64>() * *count as f64;
        row[2] += t.division.support.values().sum::<f64>() * *count as f64;
    }
    row[9] = 100. * row[9] / row[0];
    row[10] = 100. * row[10] / row[0];
    row
}

/// Read the game date independently of the filename.
fn month(date: &str) -> Option<Month> {
    let mut p = date.trim_matches('"').split('.');
    let y = p.next()?.parse().ok()?;
    let m = p.next()?.parse().ok()?;
    (1..=12).contains(&m).then_some((y, m))
}

/// States present only on the first side, valued at that checkpoint.
fn exclusive(a: &crate::save::Assets, b: &crate::save::Assets) -> [f64; 4] {
    let mut sum = [0.; 4];
    for (id, values) in &a.by_state {
        if !b.by_state.contains_key(id) {
            sum[0] += 1.;
            for i in 0..3 {
                sum[i + 1] += values[i];
            }
        }
    }
    sum
}

/// Show changes over time within one run separately from comparisons across runs.
fn transition(
    run: usize,
    tag: &str,
    from: Month,
    to: Month,
    old: &crate::save::Assets,
    new: &crate::save::Assets,
) {
    let gained = exclusive(new, old);
    let lost = exclusive(old, new);
    let retained_civs = new.civ - old.civ - gained[1] + lost[1];
    let retained_mils = new.mil - old.mil - gained[2] + lost[2];
    println!("  {tag} run {run} {}-{:02} to {}-{:02} | gained {} states ({} civ, {} mil, {} available MP) | lost {} states ({} civ, {} mil, {} available MP) | retained states {retained_civs:+} civ, {retained_mils:+} mil",from.0,from.1,to.0,to.1,gained[0],gained[1],gained[2],gained[3],lost[0],lost[1],lost[2],lost[3]);
}

/// Read a batch or an individual run, retaining only measurements.
fn load(
    model: &mut Model,
    folder: &Path,
    tag: Option<&str>,
    year: Option<u32>,
) -> Result<BTreeMap<Month, Point>> {
    let mut runs = runs_in(folder);
    for entry in std::fs::read_dir(folder)
        .map_err(|e| Failure(e.to_string()))?
        .flatten()
    {
        let name = entry.file_name();
        if let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("run_"))
            .and_then(|s| s.parse::<usize>().ok())
        {
            if entry.path().is_dir() && !runs.iter().any(|r| r.run == id) {
                eprintln!("Warning: run_{id} has no saves");
            }
        }
    }
    if runs.is_empty() {
        let path = folder
            .canonicalize()
            .map_err(|e| Failure(format!("{}: {e}", folder.display())))?;
        if let Some(parent) = path.parent() {
            runs = runs_in(parent)
                .into_iter()
                .filter(|r| r.saves[0].parent() == Some(path.as_path()))
                .collect();
        }
    }
    if runs.is_empty() {
        return Err(Failure(format!(
            "No runs with saves in {}",
            folder.display()
        )));
    }
    let versions: BTreeSet<_> = runs.iter().map(|r| version_name(&r.saves[0])).collect();
    println!(
        "{}: {} runs with saves, versions {:?}",
        folder.display(),
        runs.len(),
        versions
    );
    if versions.len() > 1 {
        return Err(Failure(
            "Mixed versions, select individual run folders".into(),
        ));
    }
    let mut data = BTreeMap::<Month, Point>::new();
    let total = runs.len();
    let types = model.types.clone();
    for run in runs {
        let mut previous: Option<(String, crate::operations::Board)> = None;
        let mut encounters = crate::encounters::History::default();
        let mut history = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut wars = HashMap::<String, Month>::new();
        each_save(&run.saves, Some(&types), |file, save| {
            let key = month(&save.date)
                .ok_or_else(|| Failure(format!("Bad date in {}", file.display())))?;
            if seen.last().is_some_and(|prev| *prev > key) {
                return Err(Failure(format!(
                    "Saves out of chronological order at {}",
                    file.display()
                )));
            }
            for n in save.nations.values().filter(|n| !n.opponents.is_empty()) {
                wars.insert(n.tag.clone(), key);
            }
            if let Some(t) = tag {
                let board = crate::operations::Board::read(&save);
                if let Some((date, old)) = &previous {
                    if year.is_none_or(|y| y == key.0) {
                        let line = old.transition(&board, t).unwrap_or_else(|| {
                            "incomplete division IDs or missing country".to_string()
                        });
                        println!("  {t} run {} {date} -> {} | {line}", run.run, save.date);
                    }
                }
                previous = Some((save.date.clone(), board));
                encounters.observe(&save, t, run.run, year.is_none_or(|y| y == key.0));
                history.insert(key, save.nations.get(t).map(|n| n.economy.assets.clone()));
            }
            if !seen.insert(key) {
                return Err(Failure(format!("Duplicate month in {}", file.display())));
            }
            if year.is_some_and(|y| y != key.0) {
                return Ok(());
            }
            if !save.observing {
                eprintln!("Warning: observer mode not detected in {}", file.display());
            }
            let point = data.entry(key).or_default();
            point.runs += 1;
            for n in save
                .nations
                .values()
                .filter(|n| tag.is_none_or(|t| t == n.tag))
            {
                point
                    .nations
                    .entry(n.tag.clone())
                    .or_default()
                    .entry(context(
                        &save,
                        n,
                        key,
                        tag.is_some(),
                        run.run,
                        wars.get(&n.tag).copied(),
                    ))
                    .or_default()
                    .push(measure(n, model));
            }
            Ok(())
        })?;
        if let Some(t) = tag {
            let mut prev = None;
            for (key, current) in &history {
                if let (Some((from, old)), Some(new)) = (prev, current) {
                    if year.is_none_or(|y| y == key.0) {
                        transition(run.run, t, from, *key, old, new);
                    }
                }
                prev = current.as_ref().map(|a| (*key, a));
            }
        }
    }
    for (key, point) in &data {
        if point.runs < total {
            eprintln!(
                "Warning: {}-{:02} has saves for {}/{} runs in {}",
                key.0,
                key.1,
                point.runs,
                total,
                folder.display()
            );
        }
    }
    Ok(data)
}

/// Mean and range across runs at one date.
fn stats(rows: &[Sample], i: usize) -> (f64, f64, f64) {
    let v = rows.iter().map(|r| r[i]);
    (
        v.clone().sum::<f64>() / rows.len() as f64,
        v.clone().fold(f64::INFINITY, f64::min),
        v.fold(f64::NEG_INFINITY, f64::max),
    )
}

/// Report candidate minus baseline with missing observations kept separate.
pub fn compare(a: &Path, b: &Path, tag: Option<&str>, year: Option<u32>) -> Result<()> {
    let tag = tag.map(str::to_ascii_uppercase);
    let (conflicts, places) = crate::progress::targets(&crate::chain_gen::load()?)?;
    let mut model = Model {
        field: crate::field::Model::load()?,
        conflicts,
        places,
        types: crate::cost::Costs::get().archetypes(),
    };
    println!(
        "Gear and chain estimates use current worktree definitions. Percent deltas in points."
    );
    let left = load(&mut model, a, tag.as_deref(), year)?;
    let right = load(&mut model, b, tag.as_deref(), year)?;
    let mut compared = false;
    println!("Mean [min,max] across runs. Delta = candidate - baseline.");
    for key in left.keys().chain(right.keys()).collect::<BTreeSet<_>>() {
        let (y, m) = key;
        let (Some(l), Some(r)) = (left.get(key), right.get(key)) else {
            println!(
                "{y}-{m:02} missing {}",
                if left.contains_key(key) {
                    "candidate"
                } else {
                    "baseline"
                }
            );
            continue;
        };
        println!(
            "\n{y}-{m:02}   baseline runs {}   candidate runs {}",
            l.runs, r.runs
        );
        for name in l
            .nations
            .keys()
            .chain(r.nations.keys())
            .collect::<BTreeSet<_>>()
        {
            let empty = BTreeMap::new();
            let baseline = l.nations.get(name).unwrap_or(&empty);
            let candidate = r.nations.get(name).unwrap_or(&empty);
            if tag.is_none()
                && baseline
                    .values()
                    .chain(candidate.values())
                    .flatten()
                    .all(|r| r[0] == 0. && r[11] == 0.)
            {
                continue;
            }
            let counts =
                |map: &BTreeMap<String, Vec<Sample>>| map.values().map(Vec::len).sum::<usize>();
            if counts(baseline) != l.runs || counts(candidate) != r.runs {
                println!(
                    "{name} INCONCLUSIVE: missing observations, baseline {}/{}, candidate {}/{}",
                    counts(baseline),
                    l.runs,
                    counts(candidate),
                    r.runs
                );
            }
            for label in baseline
                .keys()
                .chain(candidate.keys())
                .collect::<BTreeSet<_>>()
            {
                let x = baseline.get(label).map(Vec::as_slice).unwrap_or_default();
                let z = candidate.get(label).map(Vec::as_slice).unwrap_or_default();
                compared = true;
                println!(
                    "{name} | {label} | baseline {} candidate {}",
                    x.len(),
                    z.len()
                );
                if x.is_empty() || z.is_empty() {
                    println!("  INCONCLUSIVE: no matching context. No cross-context delta.");
                    if tag.is_some() {
                        let rows = if x.is_empty() { z } else { x };
                        for (i, metric) in LABELS.iter().enumerate() {
                            if rows.iter().all(|r| r[i].is_finite()) {
                                let (avg, min, max) = stats(rows, i);
                                println!("  {metric:<14} {avg:8.1} [{min:.1},{max:.1}]");
                            }
                        }
                    }
                    continue;
                }
                for (i, label) in LABELS.iter().enumerate() {
                    if x.iter().chain(z).any(|row| !row[i].is_finite()) {
                        println!("{name} {label:<14} unavailable");
                        continue;
                    }
                    let (avg, lo, hi) = stats(x, i);
                    let (new, min, max) = stats(z, i);
                    println!("{name} {label:<14} {avg:8.1} [{lo:.1},{hi:.1}] -> {new:8.1} [{min:.1},{max:.1}]  {:+.1}",new-avg);
                }
            }
        }
    }
    if !compared {
        return Err(Failure(
            "No comparable nation and month for these filters".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_conquest_from_retained_growth() {
        let mut a = crate::save::Assets::default();
        let mut b = crate::save::Assets::default();
        a.by_state.insert(1, [5., 2., 150.]);
        a.by_state.insert(2, [1., 0., 0.]);
        b.by_state.insert(1, [6., 5., 99.]);
        b.by_state.insert(3, [3., 4., 200.]);
        assert_eq!(exclusive(&b, &a), [1., 3., 4., 200.]);
        assert_eq!(exclusive(&a, &b), [1., 1., 0., 0.]);
    }
    #[test]
    fn aligns_months() {
        assert_eq!(month("2275.2.1.2"), Some((2275, 2)));
        assert_eq!(month("2275.13.1"), None);
    }
    #[test]
    fn includes_zero_armies() {
        assert_eq!(stats(&[[0.; 31], [12.; 31]], 1), (6., 0., 12.));
    }
}
