//! Monthly field equipment depletion estimates and campaign holdouts.
use crate::{
    cost::Costs,
    encounters::day,
    files::{in_mod, list_files},
    pdx::{parse_shared, Failure, Result},
    run::runs_in,
    save::each_save,
    version::version_name,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Run {
    version: String,
    months: usize,
    cells: BTreeMap<String, [f64; 3]>,
}
type Runs = BTreeMap<String, Run>;
type Stock = HashMap<String, [f64; 3]>;
pub(crate) type Frame = HashMap<(String, String, i64), (u32, Option<String>, Stock)>;

fn observe(run: &mut Run, a: &Frame, b: &Frame, map: &HashMap<u32, String>) {
    visit(a, b, map, |_, k, ic, loss| accumulate(run, k, ic, loss));
    run.months += 1;
}

fn visit(
    a: &Frame,
    b: &Frame,
    map: &HashMap<u32, String>,
    mut record: impl FnMut(&str, String, f64, f64),
) {
    for (key, (p, before, items)) in a {
        let Some((q, after, end)) = b.get(key) else {
            continue;
        };
        let Some(t) = map.get(p) else { continue };
        let terrain = match t.as_str() {
            "plains" => "plain",
            "desert" | "hills" | "mountain" => "rough",
            "ocean" | "lakes" => continue,
            _ => "other",
        };
        let fought = if after.is_some() && after != before {
            "fought"
        } else {
            "held"
        };
        for (kind, &[amount, ic, r]) in items {
            if amount <= 0. || ic <= 0. || !ic.is_finite() {
                continue;
            }
            let left = end.get(kind).map_or(0., |x| x[0]);
            let loss = (1. - left / amount).clamp(0., 1.);
            let k = format!(
                "{kind}/{fought}/{}/{}/{}/{}",
                if p == q { "same" } else { "moved" },
                terrain,
                if r / amount < 0.825 { "low" } else { "high" },
                t
            );
            record(&key.0, k, ic, loss);
        }
    }
}

fn accumulate(run: &mut Run, k: String, ic: f64, loss: f64) {
    let cell = run.cells.entry(k).or_default();
    cell[0] += ic;
    cell[1] += ic * loss;
    cell[2] += ic * loss * loss;
}

pub(crate) fn definitions() -> Result<(HashMap<String, f64>, HashMap<u32, String>)> {
    let mut reliability = HashMap::new();
    for file in list_files(&in_mod(&["common", "units", "equipment"])) {
        let root = parse_shared(&file)?;
        for node in &root.get_block("equipments").nodes {
            if let Some(r) = node
                .as_block()
                .and_then(|b| b.get("reliability"))
                .and_then(|s| s.parse::<f64>().ok())
            {
                reliability.insert(node.key.clone(), r);
            }
        }
    }
    if reliability.is_empty() {
        return Err(Failure("No equipment reliability definitions".into()));
    }
    let map = String::from_utf8_lossy(&fs::read(in_mod(&["map", "definition.csv"]))?)
        .lines()
        .filter_map(|l| {
            let mut fields = l.split(';');
            Some((fields.next()?.parse().ok()?, fields.nth(5)?.to_string()))
        })
        .collect();
    Ok((reliability, map))
}

pub(crate) fn frame(save: &crate::save::Save, reliability: &HashMap<String, f64>) -> Frame {
    let costs = Costs::get();
    let mut frame = Frame::new();
    for n in save.nations.values() {
        for u in &n.readiness.fielded {
            let Some(loc) = u.location else {
                continue;
            };
            if u.identity.is_empty() {
                continue;
            }
            let mut items = Stock::new();
            for (kind, name, count) in &u.gear {
                let Some(r) = reliability.get(name).or_else(|| reliability.get(kind)) else {
                    continue;
                };
                let v = items.entry(kind.clone()).or_default();
                v[0] += count;
                v[1] += count * costs.version_ic(kind, name);
                v[2] += count * r;
            }
            frame.insert(
                (n.tag.clone(), u.identity.clone(), u.template.id),
                (loc, u.last_combat.clone(), items),
            );
        }
    }
    frame
}

pub(crate) type Months = BTreeMap<i64, BTreeMap<String, Run>>;

pub(crate) fn month(a: &Frame, b: &Frame, map: &HashMap<u32, String>) -> BTreeMap<String, Run> {
    let mut nations = BTreeMap::new();
    visit(a, b, map, |tag, k, ic, loss| {
        accumulate(nations.entry(tag.to_owned()).or_default(), k, ic, loss)
    });
    nations
}

pub(crate) fn attach(
    runs: &[Months],
    bouts: &mut [crate::overperformance::Bout],
) -> Vec<(usize, [f64; 7])> {
    let mut checks = Vec::new();
    let totals: Vec<_> = runs
        .iter()
        .map(|months| {
            let mut total = Run::default();
            for run in months.values().flat_map(|tags| tags.values()) {
                for (key, values) in &run.cells {
                    for (v, x) in total
                        .cells
                        .entry(key.clone())
                        .or_default()
                        .iter_mut()
                        .zip(values)
                    {
                        *v += x;
                    }
                }
            }
            total
        })
        .collect();
    for (i, run) in totals.iter().enumerate() {
        if run.cells.is_empty() {
            continue;
        }
        let rates = fit(totals
            .iter()
            .enumerate()
            .filter_map(|(j, r)| (i != j).then_some(r)));
        if !rates.is_empty() {
            let errors = score(&rates, run);
            checks.push((i + 1, errors));
            println!("Monthly depletion run {} held-out MSE x 1M, pooled {:.3}, terrain and reliability {:.3}", i+1, errors[0], errors[6]);
        }
        let fill = |side: &mut [Option<f64>; 9], samples: &[&Run]| {
            if samples.is_empty() {
                return;
            }
            let mut exposure = 0.;
            let mut lost = 0.;
            let mut expected = 0.;
            for (key, &[ic, loss, _]) in samples.iter().flat_map(|s| &s.cells) {
                exposure += ic;
                lost += loss;
                expected += ic * estimates(&rates, key)[6];
            }
            side[4] = Some(lost);
            side[5] = (!rates.is_empty()).then_some(expected);
            side[6] = Some(exposure);
        };
        for bout in bouts.iter_mut().filter(|b| b.run == i) {
            for (point, pair) in bout.timeline.iter().zip(&mut bout.sustain) {
                let Some(tags) = runs[i].get(&(bout.start + point[0] as i64)) else {
                    continue;
                };
                for (tag, side) in bout.tags.iter().zip(pair) {
                    fill(side, &tags.get(tag).into_iter().collect::<Vec<_>>());
                }
            }
            for ((point, pair), coalition) in bout
                .timeline_allied
                .iter()
                .zip(&mut bout.sustain_allied)
                .zip(&bout.coalitions)
            {
                let Some(tags) = runs[i].get(&(bout.start + point[0] as i64)) else {
                    continue;
                };
                for (members, side) in coalition.iter().zip(pair) {
                    fill(
                        side,
                        &members
                            .iter()
                            .filter_map(|t| tags.get(t))
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
    }
    checks
}

fn extract(batches: &[PathBuf]) -> Result<Runs> {
    let (reliability, map) = definitions()?;
    let costs = Costs::get();
    let types = costs.archetypes();
    let mut data = Runs::new();
    for batch in batches {
        for run in runs_in(batch) {
            let id = format!("{}/run_{}", batch.canonicalize()?.display(), run.run);
            let files: Vec<_> = run
                .saves
                .into_iter()
                .filter(|p| {
                    p.metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age.as_secs() > 15)
                })
                .collect();
            if files.len() < 2 || data.contains_key(&id) {
                continue;
            }
            let mut result = Run {
                version: version_name(&files[0]),
                ..Default::default()
            };
            let mut previous: Option<(i64, Frame)> = None;
            each_save(&files, Some(&types), |path, save| {
                let date = day(&save.date)
                    .filter(|_| save.observing)
                    .ok_or_else(|| Failure(format!("Invalid observer save {}", path.display())))?;
                let frame = frame(&save, &reliability);
                if let Some((old, a)) = &previous {
                    if (28..=31).contains(&(date - old)) {
                        observe(&mut result, a, &frame, &map)
                    }
                }
                previous = Some((date, frame));
                Ok(())
            })?;
            println!(
                "{id} {} monthly intervals, version {}",
                result.months, result.version
            );
            if !result.cells.is_empty() {
                data.insert(id, result);
            }
        }
    }
    Ok(data)
}

type Rates = HashMap<String, [f64; 2]>;
fn fit<'a>(runs: impl Iterator<Item = &'a Run>) -> Rates {
    let mut rates = Rates::new();
    for run in runs {
        for (k, v) in &run.cells {
            for prefix in std::iter::once("")
                .chain(k.match_indices('/').map(|(i, _)| &k[..i]))
                .chain(std::iter::once(k.as_str()))
            {
                let x = rates.entry(prefix.to_owned()).or_default();
                x[0] += v[0];
                x[1] += v[1];
            }
        }
    }
    rates
}

fn estimates(rates: &Rates, k: &str) -> [f64; 7] {
    let mut result = [0.; 7];
    let mut p = 0.;
    for (j, prefix) in std::iter::once("")
        .chain(k.match_indices('/').map(|(i, _)| &k[..i]))
        .chain(std::iter::once(k))
        .enumerate()
    {
        if let Some(&[w, l]) = rates.get(prefix) {
            let prior = if j == 0 { 0. } else { 50000. };
            p = (l + prior * p) / (w + prior);
        }
        result[j] = p;
    }
    result
}

fn score(rates: &Rates, test: &Run) -> [f64; 7] {
    let mut mse = [0.; 7];
    let mut total = 0.;
    for (k, &[ic, loss, sq]) in &test.cells {
        for (j, p) in estimates(rates, k).into_iter().enumerate() {
            mse[j] += sq - 2. * p * loss + p * p * ic;
        }
        total += ic;
    }
    mse.map(|v| v / total * 1e6)
}
fn report(train: &Runs, test: &Runs, mode: &str) {
    println!("{mode} IC-weighted MSE x 1M: constant, category, fought, movement, terrain group, reliability, specific terrain");
    let mut scores = Vec::new();
    for (id, r) in test {
        let rates = fit(train
            .iter()
            .filter(|(k, v)| match mode {
                "version" => v.version != r.version,
                "run" => k != &id,
                _ => true,
            })
            .map(|(_, v)| v));
        if rates.is_empty() {
            continue;
        }
        let s = score(&rates, r);
        println!("{} {} {s:.3?}", r.version, id.rsplit('/').next().unwrap());
        scores.push(s);
    }
    if scores.is_empty() {
        println!("No eligible held-out runs");
        return;
    }
    for j in 1..7 {
        let gain = scores.iter().map(|s| s[j - 1] - s[j]).sum::<f64>() / scores.len() as f64;
        println!(
            "{} gain {gain:+.4} improved {}/{}",
            [
                "",
                "category",
                "fought",
                "movement",
                "terrain group",
                "reliability",
                "specific terrain"
            ][j],
            scores.iter().filter(|s| s[j] < s[j - 1]).count(),
            scores.len()
        );
    }
}

pub fn run(batches: &[PathBuf], freeze: Option<PathBuf>, evaluate: Option<PathBuf>) -> Result<()> {
    let baseline = if let Some(path) = evaluate {
        Some(serde_json::from_slice::<Runs>(&fs::read(path)?).map_err(|e| Failure(e.to_string()))?)
    } else {
        None
    };
    let mut data = extract(batches)?;
    if let Some(old) = baseline {
        data.retain(|k, _| !old.contains_key(k));
        report(&old, &data, "frozen");
        return Ok(());
    }
    if data.len() < 2 {
        return Err(Failure("Need two monthly runs".into()));
    }
    report(&data, &data, "run");
    report(&data, &data, "version");
    if let Some(path) = freeze {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        serde_json::to_writer(file, &data).map_err(|e| Failure(e.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monthly_checks_leave_the_entire_campaign_out() {
        let campaign = |loss: f64| {
            let mut run = Run::default();
            accumulate(
                &mut run,
                "gun/held/same/plain/high/plains".into(),
                100.,
                loss,
            );
            Months::from([(30, BTreeMap::from([("NCR".into(), run)]))])
        };
        assert!(attach(&[campaign(0.1)], &mut []).is_empty());
        let checks = attach(&[campaign(0.1), campaign(0.2)], &mut []);
        assert_eq!(checks.len(), 2);
        for (_, errors) in checks {
            for error in errors {
                assert!((error - 10000.).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn unseen_categories_use_training_rate() {
        let mut a = Run::default();
        a.cells
            .insert("gun/held/same/plain/high/plains".into(), [100., 10., 1.]);
        let mut b = Run::default();
        b.cells
            .insert("tank/fought/moved/rough/low/hills".into(), [100., 20., 4.]);
        for v in score(&fit([&a].into_iter()), &b) {
            assert!((v - 10000.).abs() < 1e-6)
        }
    }
}
