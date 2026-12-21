//! Persistent campaign observations and held-out province loss forecasts.
use crate::{
    files::in_mod,
    fronts,
    pdx::{Failure, Result},
    run::runs_in,
    version,
};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{collections::BTreeMap, fs, path::PathBuf};

#[derive(clap::Subcommand)]
pub enum DatasetCommand {
    /// Refresh observations from monthly observer batches
    Update {
        #[arg(required=true,num_args=1..)]
        batches: Vec<PathBuf>,
    },
}
#[derive(clap::Subcommand)]
pub enum ModelCommand {
    /// Fit a candidate on all cached campaigns
    Train,
    /// Hold out each campaign in turn
    Validate,
    /// Show fitted effects per training standard deviation
    Explain,
}

const N: usize = 10;
type Features = [f64; N];
const LABELS: [&str; N] = [
    "outnumbered",
    "empty",
    "defenders",
    "adjacent enemies",
    "log attack",
    "log defense",
    "front density",
    "friendly exits",
    "no rear reserve",
    "disconnected",
];

#[derive(Serialize, Deserialize)]
pub struct Row {
    pub key: (String, String, String, String, u32),
    pub x: Features,
    pub lost: bool,
    pub units: Vec<Unit>,
}
#[derive(Serialize, Deserialize)]
pub struct Unit {
    pub id: String,
    pub missing: bool,
    pub isolated: Option<bool>,
}
#[derive(Serialize, Deserialize)]
struct Campaign {
    version: String,
    saves: Vec<String>,
    rows: Vec<Row>,
}
#[derive(Serialize, Deserialize)]
struct Dataset {
    extractor: String,
    campaigns: BTreeMap<String, Campaign>,
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(name)
}
const DATA: &str = "front-v2.json";
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha1::digest(bytes))
}
fn write(name: &str, value: &impl Serialize) -> Result<()> {
    let dest = path(name);
    fs::create_dir_all(dest.parent().unwrap())?;
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(
        &tmp,
        serde_json::to_vec(value).map_err(|e| Failure(e.to_string()))?,
    )?;
    Ok(fs::rename(tmp, dest)?)
}
fn read<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|e| Failure(e.to_string()))
}
impl DatasetCommand {
    pub fn run(self) -> Result<()> {
        let Self::Update { batches } = self;
        let mut extractor = version::current_version().id;
        for file in ["provinces.bmp", "definition.csv", "adjacencies.csv"] {
            extractor.push_str(&digest(&fs::read(in_mod(&["map", file]))?));
        }
        let mut db = if path(DATA).exists() {
            read::<Dataset>(&fs::read(path(DATA))?)?
        } else {
            Dataset {
                extractor: extractor.clone(),
                campaigns: BTreeMap::new(),
            }
        };
        let changed = db.extractor != extractor;
        let mut pending = BTreeMap::new();
        for batch in batches {
            let mut found = false;
            for r in runs_in(&batch) {
                if r.saves.len() < 2 {
                    continue;
                }
                found = true;
                let id = format!("{} run {}", batch.canonicalize()?.display(), r.run);
                pending.insert(id, r.saves);
            }
            if !found {
                return Err(Failure(format!(
                    "No checkpoint pairs in {}",
                    batch.display()
                )));
            }
        }
        if changed && db.campaigns.keys().any(|k| !pending.contains_key(k)) {
            return Err(Failure(
                "Mod or map changed. Supply all cached batches together to refresh.".into(),
            ));
        }
        db.extractor = extractor;
        let mut reader = None;
        for (id, paths) in pending {
            let version = version::version_name(&paths[0]);
            let saves = paths
                .iter()
                .map(|p| Ok(digest(&crate::save::save_bytes(p)?)))
                .collect::<Result<Vec<_>>>()?;
            if !changed
                && db
                    .campaigns
                    .get(&id)
                    .is_some_and(|c| c.saves == saves && c.version == version)
            {
                println!("cached {id}");
                continue;
            }
            println!("extracting {id}");
            if reader.is_none() {
                reader = Some(fronts::Extractor::load()?)
            }
            let rows = reader.as_ref().unwrap().rows(paths)?;
            println!(
                "{} rows, {} losses, version {version}",
                rows.len(),
                rows.iter().filter(|r| r.lost).count()
            );
            db.campaigns.insert(
                id,
                Campaign {
                    version,
                    saves,
                    rows,
                },
            );
        }
        let mut seen = std::collections::HashSet::new();
        for c in db.campaigns.values() {
            if c.saves.iter().any(|s| !seen.insert(s)) {
                return Err(Failure("Duplicate checkpoint across or within runs".into()));
            }
        }
        println!(
            "{} campaigns, {} observations in {}",
            db.campaigns.len(),
            db.campaigns.values().map(|c| c.rows.len()).sum::<usize>(),
            path(DATA).display()
        );
        if reader.is_some() {
            write(DATA, &db)?;
        }
        Ok(())
    }
}
/// Outcome measured at the following observer checkpoint.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Target {
    Province,
    Missing,
    Isolated,
}
impl Target {
    fn select(self, c: &mut Campaign) {
        if matches!(self, Self::Province) {
            return;
        }
        let mut rows = Vec::new();
        for r in &c.rows {
            for unit in &r.units {
                let outcome = match self {
                    Self::Missing => Some(unit.missing),
                    Self::Isolated => unit.isolated.filter(|_| !unit.missing),
                    Self::Province => unreachable!(),
                };
                if let Some(lost) = outcome {
                    rows.push(Row {
                        key: r.key.clone(),
                        x: r.x,
                        lost,
                        units: Vec::new(),
                    });
                }
            }
        }
        c.rows = rows;
    }
}
#[derive(Serialize, Deserialize)]
struct Fit {
    mean: Features,
    scale: Features,
    beta: Features,
    intercept: f64,
}
fn probability(z: f64) -> f64 {
    1. / (1. + (-z).exp())
}
impl Fit {
    fn predict(&self, r: &Row) -> f64 {
        probability(
            self.intercept
                + (0..N)
                    .map(|j| self.beta[j] * (r.x[j] - self.mean[j]) / self.scale[j])
                    .sum::<f64>(),
        )
    }
}
fn training<'a>(groups: &[&'a Campaign], omit: Option<usize>) -> Vec<&'a Row> {
    groups
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != omit)
        .flat_map(|(_, c)| &c.rows)
        .collect()
}
fn fit(rows: &[&Row], width: usize) -> Fit {
    let n = rows.len() as f64;
    let rate = (rows.iter().filter(|r| r.lost).count() as f64 + 0.5) / (n + 1.);
    let mut m = Fit {
        mean: [0.; N],
        scale: [1.; N],
        beta: [0.; N],
        intercept: (rate / (1. - rate)).ln(),
    };
    for j in 0..width {
        m.mean[j] = rows.iter().map(|r| r.x[j]).sum::<f64>() / n;
        let sd = (rows
            .iter()
            .map(|r| (r.x[j] - m.mean[j]).powi(2))
            .sum::<f64>()
            / n)
            .sqrt();
        if sd > 1e-8 {
            m.scale[j] = sd
        }
    }
    let samples: Vec<(Features, f64)> = rows
        .iter()
        .map(|r| {
            (
                std::array::from_fn(|j| {
                    if j < width {
                        (r.x[j] - m.mean[j]) / m.scale[j]
                    } else {
                        0.
                    }
                }),
                r.lost as u8 as f64,
            )
        })
        .collect();
    for _ in 0..400 {
        let mut grad = [0.; N];
        let mut bias = 0.;
        for (x, y) in &samples {
            let err =
                probability(m.intercept + (0..width).map(|j| m.beta[j] * x[j]).sum::<f64>()) - y;
            bias += err;
            for j in 0..width {
                grad[j] += err * x[j]
            }
        }
        let step = 3.5 / (width + 1) as f64;
        m.intercept -= step * bias / n;
        for j in 0..width {
            m.beta[j] -= step * (grad[j] / n + 0.02 * m.beta[j])
        }
    }
    m
}
fn interval(values: &[f64]) -> (f64, f64) {
    let mut state = 49281u64;
    let mut draws = Vec::new();
    for _ in 0..4000 {
        let mut sum = 0.;
        for _ in values {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            sum += values[(state % values.len() as u64) as usize];
        }
        draws.push(sum / values.len() as f64);
    }
    draws.sort_by(f64::total_cmp);
    (draws[100], draws[3899])
}
fn validate(groups: &[&Campaign]) -> Result<()> {
    if groups.len() < 2 {
        return Err(Failure("Need at least two nonempty campaigns".into()));
    }
    let mut bins = [[0.; 3]; 10];
    let mut scores = Vec::new();
    println!("Held-out Brier scores (lower is better)");
    println!("run    rows    rate   outnumbered    full   full log loss");
    for (i, c) in groups.iter().enumerate() {
        let train = training(groups, Some(i));
        let base = train.iter().filter(|r| r.lost).count() as f64 / train.len() as f64;
        let simple = fit(&train, 1);
        let full = fit(&train, N);
        let mut score = [0.; 4];
        for r in &c.rows {
            let y = r.lost as u8 as f64;
            let p = full.predict(r);
            for (s, q) in score.iter_mut().zip([base, simple.predict(r), p]) {
                *s += (q - y).powi(2);
            }
            score[3] -= if r.lost { p } else { 1. - p }.max(1e-15).ln();
            let bin = &mut bins[((p * 10.) as usize).min(9)];
            bin[0] += 1.;
            bin[1] += p;
            bin[2] += y;
        }
        for s in &mut score {
            *s /= c.rows.len() as f64
        }
        println!(
            "{:3} {:7}  {:.5}     {:.5}   {:.5}   {:.5}",
            i + 1,
            c.rows.len(),
            score[0],
            score[1],
            score[2],
            score[3]
        );
        scores.push(score);
    }
    let n = scores.len() as f64;
    let avg = |j: usize| scores.iter().map(|s| s[j]).sum::<f64>() / n;
    println!(
        "Equal-run Brier: rate {:.5}, outnumbered {:.5}, full {:.5}",
        avg(0),
        avg(1),
        avg(2)
    );
    let event_runs = groups
        .iter()
        .filter(|c| c.rows.iter().any(|r| r.lost))
        .count();
    let mut better = event_runs >= 2;
    if !better {
        println!("Too few campaigns with events for a reliable comparison.")
    }
    for j in 0..2 {
        let gains: Vec<_> = scores.iter().map(|s| s[j] - s[2]).collect();
        let (lo, hi) = interval(&gains);
        println!(
            "Gain over {} {:+.5}, 95% run bootstrap [{lo:+.5}, {hi:+.5}], improved {}/{}",
            ["rate", "outnumbered"][j],
            avg(j) - avg(2),
            gains.iter().filter(|&&g| g > 0.).count(),
            groups.len()
        );
        better &= lo > 0.;
    }
    println!(
        "{}",
        if better {
            "Candidate ahead on both comparisons"
        } else {
            "Inconclusive or worse against a baseline"
        }
    );
    if groups.len() < 10 {
        println!("Few runs. Intervals are exploratory and omit refitting uncertainty.")
    }
    println!("Pooled calibration by predicted risk: rows, forecast, observed");
    for [count, p, y] in bins {
        if count > 0. {
            println!("{count:6}  {:.3}  {:.3}", p / count, y / count)
        }
    }
    Ok(())
}
impl ModelCommand {
    pub fn run(self, target: Target) -> Result<()> {
        let artifact = match target {
            Target::Province => "province-fit-v2.json",
            Target::Missing => "missing-fit-v2.json",
            Target::Isolated => "isolated-fit-v2.json",
        };
        println!("Outcome {target:?}");
        let bytes =
            fs::read(path(DATA)).map_err(|e| Failure(format!("Run dataset update first ({e})")))?;
        let id = digest(&bytes);
        let mut db: Dataset = read(&bytes)?;
        let mut groups = Vec::new();
        for (name, c) in &mut db.campaigns {
            target.select(c);
            if !c.rows.is_empty() {
                groups.push(&*c);
                println!(
                    "{} {name} ({}) events {}/{}",
                    groups.len(),
                    c.version,
                    c.rows.iter().filter(|r| r.lost).count(),
                    c.rows.len()
                )
            }
        }
        if groups.is_empty() {
            return Err(Failure("No continuing-war observations".into()));
        }
        match self {
            Self::Validate => validate(&groups),
            Self::Train => {
                let rows = training(&groups, None);
                if rows.iter().all(|r| r.lost == rows[0].lost) {
                    return Err(Failure("Training requires both outcomes".into()));
                }
                let m = fit(&rows, N);
                write(artifact, &(id, m))?;
                println!(
                    "Candidate fitted on {} rows in {}",
                    rows.len(),
                    path(artifact).display()
                );
                Ok(())
            }
            Self::Explain => {
                let (source, m): (String, Fit) = read(
                    &fs::read(path(artifact))
                        .map_err(|e| Failure(format!("Run model train first ({e})")))?,
                )?;
                if source != id {
                    return Err(Failure("Dataset changed. Run model train again.".into()));
                }
                println!(
                    "Log odds at mean features {:+.4}. Effects per standard deviation",
                    m.intercept
                );
                for (label, b) in LABELS.iter().zip(m.beta) {
                    println!("{b:+.4} {label}")
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn campaign(values: &[f64]) -> Campaign {
        Campaign {
            version: String::new(),
            saves: vec![],
            rows: values
                .iter()
                .map(|&x| Row {
                    key: Default::default(),
                    x: std::array::from_fn(|i| if i == 0 { x } else { 0. }),
                    lost: x > 0.,
                    units: vec![],
                })
                .collect(),
        }
    }
    #[test]
    fn held_out_values_do_not_affect_scaling() {
        let a = campaign(&[0., 1., 0., 1.]);
        let b = campaign(&[99.]);
        let m = fit(&training(&[&a, &b], Some(1)), N);
        assert_eq!(m.mean[0], 0.5);
        assert_eq!(m.scale[0], 0.5);
        assert!(m.predict(&a.rows[0]) < 0.5 && m.predict(&a.rows[1]) > 0.5);
        assert_eq!(m.beta[1], 0.);
    }
    #[test]
    fn bootstrap_resamples_whole_scores() {
        assert_eq!(interval(&[0.25, 0.25]), (0.25, 0.25));
        assert_eq!(interval(&[-1., 1.]), (-1., 1.));
    }
    #[test]
    fn single_campaign_cannot_validate() {
        assert!(validate(&[&campaign(&[0., 1.])]).is_err());
    }
}
