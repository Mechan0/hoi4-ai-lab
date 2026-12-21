//! How much better or worse each side of a war did than expected.
//!
//! The AI and the focus trees mostly start wars they expect to win, so who wins says more about
//! who picked the fight than about whose army was better. The expected result comes only from
//! what a nation weighs when it starts a war: who started it, and each side's deployed manpower,
//! active military factories, divisions and the IC of the equipment its divisions hold. It is fitted on every other run and applied to the
//! run left out. What a side got beyond that is its overperformance. Army quality (equipment,
//! techs, doctrines, ideas and the battle simulation) is never part of the expectation, so it
//! can be tested against what is left.

use std::collections::{BTreeMap, BTreeSet};

/// Who started it, then the log ratios of manpower, factories, divisions and deployed IC, first
/// side over second.
mod survival;
pub const S: usize = 7;
pub const C: usize = 21;
pub const C_MAT: usize = 11;
pub const SELECTION: [&str; S] = [
    "started it",
    "manpower",
    "military factories",
    "divisions",
    "deployed IC",
    "relative protection",
    "declarer x terrain",
];
pub const Q: usize = 22 + MIX;
/// Slots for the share of the line held by each battalion group, filled from the unit files.
pub const MIX: usize = 6;
static GROUPS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Takes the battalion groups for the composition measures from the unit files: every group a
/// battalion that takes up combat width belongs to.
pub fn set_groups(units: &indexmap::IndexMap<String, crate::pdx::Block>) {
    let groups: BTreeSet<String> = units
        .values()
        .filter(|u| {
            u.get("combat_width")
                .and_then(|w| w.parse::<f64>().ok())
                .is_some_and(|w| w > 0.)
        })
        .filter_map(|u| u.get("group").map(str::to_string))
        .collect();
    if groups.len() > MIX {
        eprintln!(
            "{} battalion groups but room for {MIX}; the composition measures leave out {}",
            groups.len(),
            groups
                .iter()
                .skip(MIX)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let _ = GROUPS.set(groups.into_iter().take(MIX).collect());
}

pub fn battalion_groups() -> &'static [String] {
    GROUPS.get().map_or(&[], Vec::as_slice)
}

/// Whether a quality slot holds a measure: every one but the composition slots no group fills.
fn in_use(q: usize) -> bool {
    q < Q - MIX || q - (Q - MIX) < battalion_groups().len()
}

fn quality_name(q: usize) -> String {
    if q < Q - MIX {
        return QUALITY[q].to_string();
    }
    battalion_groups()
        .get(q - (Q - MIX))
        .map_or("unused".into(), |g| format!("{g} share"))
}

/// A quality measure's name and explanation for the charts.
fn quality_label(q: usize) -> (String, String) {
    if q < Q - MIX {
        return (QUALITY_LABELS[q].0.into(), QUALITY_LABELS[q].1.into());
    }
    match battalion_groups().get(q - (Q - MIX)) {
        Some(g) => (
            format!("{} share of the line", g.replace('_', " ")),
            format!("The share of this side's front-line combat width held by battalions in the {g} group, as the unit files group them, minus the same share for the enemy, at the save before the war. 0 is even; +0.5 means half of this side's line more than of the enemy's."),
        ),
        None => ("unused".into(), "No battalion group fills this slot.".into()),
    }
}

const QUALITY: [&str; Q - MIX] = [
    "gear",
    "+tech",
    "+doct",
    "+ideas",
    "sim roster",
    "experience",
    "org",
    "equip fill",
    "men fill",
    "supply",
    "fuel",
    "sim width",
    "front divs",
    "front held",
    "upgrades",
    "fewer gaps",
    "shorter border",
    "coalition divs",
    "coalition men",
    "coalition IC",
    "fighters",
    "ground planes",
];
/// The army quality measures as the charts name and explain them.
const QUALITY_LABELS: [(&str, &str); Q - MIX] = [
    ("equipment", "How hard each side's divisions hit the other's, from the attack, defence, breakthrough, piercing, armour, hardness and organisation of the equipment they held at the save before the war. Shown as the log of this side's figure over the enemy's: 0 is even, +0.7 about twice as strong."),
    ("equipment and technology", "The same, with each side's technology bonuses added."),
    ("equipment, technology and doctrine", "The same, with land doctrines added as well."),
    ("equipment, technology, doctrine and national spirits", "The same, with national spirits added as well."),
    ("battle simulation", "The share of casualties this side inflicted when the two sides' divisions fight simulated battles, as log odds: 0 is even, +0.7 about two casualties inflicted for each one taken."),
    ("division experience", "The mean experience of this side's divisions at the save before the war minus the enemy's, as the save gives each division's experience. 0 is even."),
    ("organisation", "How full this side's divisions' organisation was at the save before the war, against their full organisation, over the same for the enemy. Shown as a log ratio: 0 is even."),
    ("equipment filled", "The share of the equipment its divisions need that this side's divisions held at the save before the war, over the same for the enemy. Shown as a log ratio: 0 is even. The other measures already scale each division's stats by this."),
    ("manpower filled", "The share of the manpower its divisions need that this side's divisions had at the save before the war, over the same for the enemy. Shown as a log ratio: 0 is even. The other measures already scale each division's attack by this."),
    ("supply", "How supplied this side's divisions were at the save before the war, each as its current supply over the most it can hold, over the same for the enemy. Shown as a log ratio: 0 is even."),
    ("fuel", "How full this side's divisions' fuel was at the save before the war, over the same for the enemy, counting only divisions that use fuel. A division's full load isn't in the save, so it is taken as the most fuel any division of the same template holds. Shown as a log ratio: 0 is even."),
    ("battle simulation at equal width", "The same simulated battles, but with both sides given the same combat width, so it compares how good their divisions are for the width they take rather than how many there are. As log odds: 0 is even."),
    ("divisions on the border", "Divisions per province along this side's border with the enemy at the save before the war, minus the enemy's along its side of the same border. 0 is even."),
    ("border held", "The share of the enemy's border provinces where it was outnumbered by the divisions next to it, minus the same share for this side, at the save before the war. Positive means this side outnumbered the enemy along more of the border."),
    ("army improvement", "How much stronger this side's army got over about the half year before the war, by the same estimate as equipment, technology, doctrine and national spirits, comparing its army at the save before the war with its own army then, minus the same for the enemy. It covers template changes and new equipment together, and uses the save nearest half a year back that is at least 90 days back, scaled to half a year. 0 is even."),
    ("fewer gaps", "Enemy share of border provinces with no defenders minus this side's share before the war."),
    ("shorter border", "Log ratio of the enemy border province count to this side's count before the war."),
    ("coalition divisions", "Log ratio of the divisions this side and every nation fighting the same enemy had at the save before the war, against the same for the enemy. Who fights alongside whom is taken from the first save during the war."),
    ("coalition manpower", "Log ratio of the manpower in the field of this side and every nation fighting the same enemy, against the same for the enemy, counted as for coalition divisions."),
    ("coalition deployed IC", "Log ratio of the IC deployed in the divisions of this side and every nation fighting the same enemy, against the same for the enemy, counted as for coalition divisions."),
    ("coalition fighters", "Difference in the log of one plus the fighter and interceptor planes of this side and every nation fighting the same enemy, against the same for the enemy, at the save before the war."),
    ("coalition ground attack planes", "The same for every other plane: close air support, bombers and blimps."),
];
pub const K: usize = 7;
const OUTCOMES: [&str; K] = [
    "equipment damage dealt",
    "equipment damage per front IC",
    "casualties inflicted per casualty taken",
    "casualties inflicted per man deployed",
    "provinces captured",
    "territory kept",
    "enemy surrendered first",
];
/// How each outcome is worked out, for the charts, as this side's share against the enemy's.
const FORMULAS: [&str; K] = [
    "The equipment_damage war score this side earned ÷ both sides' together.",
    "This side's equipment damage ÷ the IC of the equipment its divisions held on the front with this enemy (on the border or within two provinces behind it, with a division near several enemies' borders split between them by their deployed IC), averaged over the war's saves, as a share of that and the same for the enemy. Wars where either side never had divisions on that front are left out.",
    "Casualties this side inflicted ÷ casualties inflicted by both sides.",
    "Casualties this side inflicted ÷ the manpower it had deployed at the save before the war, as a share of that and the same for the enemy.",
    "Provinces this side held captured from the enemy ÷ both sides' captured provinces, from the war's captured_provinces lists.",
    "(1 + share of its starting states the enemy lost − share of its starting states this side lost) ÷ 2.",
    "If the enemy surrendered or capitulated first: ½ + ½ × the share of all the enemy's casualties, across every war it was in, that this side caused. If this side did: ½ − ½ × the share of all this side's casualties that the enemy caused. ½ on the same day.",
];

/// One war between two nations, from the first one's side.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Bout {
    pub run: usize,
    pub tags: [String; 2],
    /// The battalion type holding the most of each side's front-line width.
    pub armies: [String; 2],
    /// The army type each side's AI was set to build, from its `ai_army_focus_` flags.
    pub plans: [String; 2],
    /// Each side's kinds of nation, from the flags the single-flag triggers in
    /// `country_triggers.txt` test, joined with `+`.
    pub kinds: [String; 2],
    /// Each side's battalion types, with each one's share of the front-line width and of the IC
    /// deployed in its divisions, most width first.
    pub mix: [Vec<(String, f64, f64)>; 2],
    /// The infantry line each side had picked, from its `ai_infantry_line_` flags.
    pub lines: [String; 2],
    /// The year the war started.
    pub year: i64,
    /// Each side's divisions at the save before the war.
    pub divisions: [usize; 2],
    /// Days from the start to the first save without the war, if it ended before the last save.
    pub duration: i64,
    pub event: bool,
    pub ended: Option<i64>,
    pub terrain_known: bool,
    pub industry: [f64; 6],
    /// Each side's healthy civilian and military factories, manpower in the field, divisions,
    /// deployed IC, fighters and other planes at the save before the war.
    pub sizes: [[f64; 7]; 2],
    pub selection: [f64; S],
    pub context: [f64; C],
    /// Log ratios of the matchup estimate at each stage, the log odds of the simulated casualty
    /// share, the difference in mean division experience, and log ratios of how full the two
    /// sides' organisation, equipment, manpower, supply and fuel were, the log odds of the
    /// simulated share at equal width, and the differences in divisions per border province and
    /// in the share of the border where the enemy was outnumbered, the difference in how much
    /// stronger each army got over the half year before, the differences in the share of the
    /// border left empty and the log ratio of border lengths, and log ratios of the divisions,
    /// manpower and deployed IC of each side's whole coalition, and the differences in the log of
    /// one plus its fighters and its other planes.
    pub quality: [Option<f64>; Q],
    /// Each as this side's share of the two, so 0.5 is even: the game's war score for equipment
    /// destroyed; that per IC of equipment deployed before the war; casualties inflicted; casualties inflicted per man deployed before the war;
    /// provinces captured; half of one plus the other side's share of states lost minus this
    /// side's; for the side whose enemy surrendered first, a half plus half the share of that
    /// enemy's casualties in all its wars that this side caused, and the same below a half for the
    /// side that surrendered, so a nation that joined without fighting gets no credit.
    pub outcomes: [Option<f64>; K],
    /// How much of each outcome there was between the two sides, where a share of a little says
    /// less than a share of a lot: equipment damage, casualties or provinces captured.
    pub volume: [Option<f64>; K],
    /// The share and volume up to the save where the running totals reached half, and after it.
    pub halves: [Option<[(f64, f64); 2]>; K],
    pub fresh: bool,
    pub single: bool,
    /// Whether each side was the other's strongest enemy by deployed IC among the wars it was in
    /// at the start, so a coalition war is one rivalry between its leaders and not every pairing.
    pub leaders: bool,
    /// For each side, the IC its divisions brought against this enemy three ways: those on the
    /// front with it, averaged over the war's saves, and its whole deployed IC so averaged times
    /// its share of the equipment damage, then of the casualties, it did to all its enemies over
    /// the war that went to this one.
    pub against: [[Option<f64>; 3]; 2],
    /// The sizes of each side with its allies against the other: its own, and those of the
    /// other side's other enemies.
    pub alliance: [[f64; 7]; 2],
    /// What each side did to the other by the last save: casualties inflicted, and the
    /// equipment_damage war score it earned.
    pub dealt: [[Option<f64>; 2]; 2],
    /// Each save while the war ran: days since it started, then for each side its deployed IC,
    /// casualties inflicted so far, equipment_damage war score earned so far and provinces it
    /// has captured from the other.
    pub timeline: Vec<[f64; 9]>,
    pub prewar: [crate::validation::strategy::Front; 2],
    pub operations: Vec<[crate::validation::strategy::Front; 2]>,
    pub start: i64,
    pub retained: [Option<[f64; 3]>; 2],
    pub after: [[Option<f64>; 2]; 2],
    pub victor: Option<usize>,
    /// Field gear percentage, available manpower, stock IC, base output, observed and expected depletion, matched IC, training and field manpower.
    pub sustain: Vec<[[Option<f64>; 9]; 2]>,
    /// The nations fighting the other side alongside each side while the war ran, with the days
    /// since it started that each was first and last seen at war with it.
    pub members: [Vec<(String, f64, f64)>; 2],
}

impl Bout {
    fn mirrored(&self) -> Self {
        Self {
            run: self.run,
            tags: [self.tags[1].clone(), self.tags[0].clone()],
            armies: [self.armies[1].clone(), self.armies[0].clone()],
            plans: [self.plans[1].clone(), self.plans[0].clone()],
            kinds: [self.kinds[1].clone(), self.kinds[0].clone()],
            mix: [self.mix[1].clone(), self.mix[0].clone()],
            lines: [self.lines[1].clone(), self.lines[0].clone()],
            year: self.year,
            divisions: [self.divisions[1], self.divisions[0]],
            duration: self.duration,
            event: self.event,
            ended: self.ended,
            terrain_known: self.terrain_known,
            industry: self.industry.map(|x| -x),
            sizes: [self.sizes[1], self.sizes[0]],
            selection: self.selection.map(|v| -v),
            context: self.context.map(|v| -v),
            quality: self.quality.map(|q| q.map(|v| -v)),
            outcomes: self.outcomes.map(|o| o.map(|v| 1. - v)),
            volume: self.volume,
            halves: self.halves.map(|h| h.map(|h| h.map(|(s, v)| (1. - s, v)))),
            fresh: self.fresh,
            single: self.single,
            leaders: self.leaders,
            against: [self.against[1], self.against[0]],
            alliance: [self.alliance[1], self.alliance[0]],
            dealt: [self.dealt[1], self.dealt[0]],
            prewar: [self.prewar[1], self.prewar[0]],
            operations: self.operations.iter().map(|v| [v[1], v[0]]).collect(),
            start: self.start,
            retained: [self.retained[1], self.retained[0]],
            after: [self.after[1], self.after[0]],
            victor: self.victor.map(|i| 1 - i),
            sustain: self.sustain.iter().map(|p| [p[1], p[0]]).collect(),
            timeline: self
                .timeline
                .iter()
                .map(|p| [p[0], p[2], p[1], p[4], p[3], p[6], p[5], p[8], p[7]])
                .collect(),
            members: [self.members[1].clone(), self.members[0].clone()],
        }
    }
}

/// A logistic fit through the origin, so swapping the two sides gives one minus the forecast.
/// Fractional outcomes are fitted the same way as yes or no ones.
pub(crate) struct Fit {
    scale: Vec<f64>,
    beta: Vec<f64>,
}

impl Fit {
    pub(crate) fn new(rows: &[(&[f64], f64)]) -> Self {
        let weighted: Vec<(&[f64], f64, f64)> = rows.iter().map(|&(x, y)| (x, y, 1.)).collect();
        Self::weighted(&weighted, 0.02)
    }

    pub(crate) fn weighted(rows: &[(&[f64], f64, f64)], l2: f64) -> Self {
        let width = rows.first().map_or(0, |r| r.0.len());
        if rows.is_empty() || width == 0 {
            return Self {
                scale: vec![1.; width],
                beta: vec![0.; width],
            };
        }
        let total_w = rows.iter().map(|r| r.2).sum::<f64>().max(1e-8);
        let mut scale = vec![1.; width];
        for (j, s) in scale.iter_mut().enumerate() {
            let sd = (rows.iter().map(|(x, _, w)| w * x[j] * x[j]).sum::<f64>() / total_w).sqrt();
            if sd > 1e-8 {
                *s = sd;
            }
        }
        let penalty = (l2 * total_w).max(1e-6);
        let mut bounds = vec![penalty; width];
        for (j, b) in bounds.iter_mut().enumerate() {
            let inv = 1. / scale[j];
            *b += 0.25
                * rows
                    .iter()
                    .map(|(x, _, w)| w * (x[j] * inv).powi(2))
                    .sum::<f64>();
        }
        let columns: Vec<Vec<_>> = (0..width)
            .map(|j| {
                let inv = 1. / scale[j];
                rows.iter()
                    .enumerate()
                    .filter(|(_, (x, _, _))| x[j] != 0.)
                    .map(|(i, &(x, y, w))| (i, x[j], x[j] * inv, y, w))
                    .collect()
            })
            .collect();
        let mut beta = vec![0.; width];
        let mut logits = vec![0.; rows.len()];
        for _ in 0..250 {
            let mut largest = 0f64;
            for j in 0..width {
                let inv = 1. / scale[j];
                let mut grad = penalty * beta[j];
                for &(i, _, scaled, y, w) in &columns[j] {
                    grad += w * (probability(logits[i]) - y) * scaled;
                }
                let step = grad / bounds[j];
                largest = largest.max(step.abs());
                beta[j] -= step;
                if step.abs() > 1e-15 {
                    let delta = step * inv;
                    for &(i, value, _, _, _) in &columns[j] {
                        logits[i] -= delta * value;
                    }
                }
            }
            if largest < 1e-8 {
                break;
            }
        }
        Self { scale, beta }
    }

    pub(crate) fn tuned(rows: &[(usize, Vec<f64>, f64, f64)], runs: &[usize]) -> Self {
        let active_runs: Vec<usize> = runs
            .iter()
            .copied()
            .filter(|&r| rows.iter().any(|row| row.0 == r))
            .collect();
        let grid = [0.008, 0.02, 0.05, 0.12];
        let best_l2 = if active_runs.len() >= 2 {
            let big: Vec<usize> = active_runs
                .iter()
                .copied()
                .filter(|&r| rows.iter().filter(|row| row.0 == r).count() >= 10)
                .collect();
            let folds = if big.len() >= 2 { &big } else { &active_runs };
            let mut best = (0.02, f64::INFINITY);
            for l2 in grid {
                let mut sq = 0.;
                let mut cnt = 0usize;
                for held in groups(folds) {
                    let tr: Vec<(&[f64], f64, f64)> = rows
                        .iter()
                        .filter(|r| !held.contains(&r.0))
                        .map(|r| (&r.1[..], r.2, r.3))
                        .collect();
                    if tr.is_empty() {
                        continue;
                    }
                    let fit = Self::weighted(&tr, l2);
                    for r in rows.iter().filter(|r| held.contains(&r.0)) {
                        sq += (r.2 - fit.predict(&r.1)).powi(2);
                        cnt += 1;
                    }
                }
                if cnt > 0 {
                    let mse = sq / cnt as f64;
                    if mse < best.1 {
                        best = (l2, mse);
                    }
                }
            }
            best.0
        } else {
            0.02
        };
        let all: Vec<(&[f64], f64, f64)> = rows.iter().map(|r| (&r.1[..], r.2, r.3)).collect();
        Self::weighted(&all, best_l2)
    }

    pub(crate) fn predict(&self, x: &[f64]) -> f64 {
        probability(self.log_odds(x))
    }
    pub(crate) fn log_odds(&self, x: &[f64]) -> f64 {
        (0..self.beta.len())
            .map(|j| self.beta[j] * x[j] / self.scale[j])
            .sum()
    }
}

/// Up to five groups of runs, taking every fifth run, so a fit's settings can be chosen by
/// scoring each group with a fit on the others.
pub(crate) fn groups(runs: &[usize]) -> Vec<Vec<usize>> {
    let n = runs.len().min(5);
    (0..n)
        .map(|g| runs.iter().skip(g).step_by(n).copied().collect())
        .collect()
}

fn probability(z: f64) -> f64 {
    1. / (1. + (-z).exp())
}

fn pearson(pairs: &[(f64, f64)]) -> Option<f64> {
    let n = pairs.len() as f64;
    if pairs.len() < 3 {
        return None;
    }
    let mx = pairs.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pairs.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut xy, mut xx, mut yy) = (0., 0., 0.);
    for (x, y) in pairs {
        xy += (x - mx) * (y - my);
        xx += (x - mx) * (x - mx);
        yy += (y - my) * (y - my);
    }
    (xx * yy > 1e-18).then(|| xy / (xx * yy).sqrt())
}

/// The middle 95% of a statistic over 2,000 draws of whole runs with replacement.
fn run_interval(runs: &[usize], stat: impl Fn(&[usize]) -> Option<f64>) -> Option<(f64, f64)> {
    let mut state = 49281u64;
    let mut draws = Vec::new();
    for _ in 0..2000 {
        let picked: Vec<usize> = runs
            .iter()
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                runs[(state % runs.len() as u64) as usize]
            })
            .collect();
        if let Some(v) = stat(&picked) {
            draws.push(v);
        }
    }
    if draws.len() < 100 {
        return None;
    }
    draws.sort_by(f64::total_cmp);
    Some((
        draws[draws.len() * 25 / 1000],
        draws[draws.len() * 975 / 1000],
    ))
}

/// Prewar material, terrain, multi-front proration, and non-border indicator terms.
pub(crate) fn material_row(b: &Bout) -> Vec<f64> {
    b.selection
        .iter()
        .copied()
        .chain(b.context[..C_MAT].iter().copied())
        .collect()
}

/// Full prewar feature vector: material & multi-front (S + C_MAT), army quality & local sim
/// (COMBINED + 4), and economy (6).
pub(crate) fn full_row(b: &Bout) -> Vec<f64> {
    b.selection
        .iter()
        .copied()
        .chain(b.context[..C_MAT].iter().copied())
        .chain(COMBINED.iter().map(|&q| b.quality[q].unwrap_or(0.)))
        .chain(b.context[C_MAT..].iter().copied())
        .chain(b.industry.iter().copied())
        .collect()
}

/// Precision weights for every outcome, estimated strictly from the provided training wars.
pub(crate) fn precision_weights(train_bouts: &[&Bout]) -> [Option<Noise>; K] {
    let owned: Vec<Bout> = train_bouts.iter().map(|b| (*b).clone()).collect();
    noise_levels(&owned)
}

pub(crate) fn bout_weight(b: &Bout, outcome: usize, noise: Option<Noise>) -> f64 {
    if let (Some(n), Some(v)) = (noise, b.volume[outcome].filter(|v| *v > 0.)) {
        n.weight(v).clamp(0.2, 1.0)
    } else {
        let d = (b.divisions[0] + b.divisions[1]) as f64;
        (d / (d + 6.)).clamp(0.3, 1.0)
    }
}

/// Each side's expected result in every outcome, fitted with that side's run left out.
fn expected(bouts: &[Bout], runs: &[usize]) -> Vec<[Option<f64>; K]> {
    use rayon::prelude::*;
    let jobs: Vec<(usize, usize)> = (0..K)
        .flat_map(|o| runs.iter().map(move |&held| (o, held)))
        .collect();
    let found: Vec<(usize, usize, Option<Fit>)> = jobs
        .par_iter()
        .map(|&(o, held)| {
            let train_runs: Vec<usize> = runs.iter().copied().filter(|&r| r != held).collect();
            let rows: Vec<(usize, Vec<f64>, f64, f64)> = bouts
                .iter()
                .skip(1)
                .step_by(2)
                .filter(|b| b.run != held)
                .filter_map(|b| Some((b.run, material_row(b), b.outcomes[o]?, 1.)))
                .collect();
            (
                o,
                held,
                (!rows.is_empty()).then(|| Fit::tuned(&rows, &train_runs)),
            )
        })
        .collect();
    let mut out = vec![[None; K]; bouts.len()];
    for (o, held, fit) in found {
        let Some(fit) = fit else { continue };
        for (i, b) in bouts.iter().enumerate() {
            if b.run == held && b.outcomes[o].is_some() {
                out[i][o] = Some(fit.predict(&material_row(b)));
            }
        }
    }
    out
}

/// The quality measures the combined model uses, by their place in [`QUALITY`]. Equipment alone,
/// with technology and with doctrine are left out, as the estimate with national spirits as well
/// carries nearly the same.
pub(crate) const COMBINED: [usize; 25] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
];

/// One side's measures for the combined model: who started it and the sizes, then the quality
/// measures in [`COMBINED`], an unknown one counted as even.
pub(crate) fn combined_row(b: &Bout) -> Vec<f64> {
    material_row(b)
        .into_iter()
        .chain(COMBINED.iter().map(|&q| b.quality[q].unwrap_or(0.)))
        .collect()
}

/// Mean squared error of a fit on the given columns of [`combined_row`], each run scored by a fit
/// on the other runs.
fn held_out_error(rows: &[(usize, Vec<f64>, f64)], runs: &[usize], cols: &[usize]) -> f64 {
    let pick = |x: &[f64]| cols.iter().map(|&c| x[c]).collect::<Vec<f64>>();
    let picked: Vec<(usize, Vec<f64>, f64)> =
        rows.iter().map(|(r, x, y)| (*r, pick(x), *y)).collect();
    let mut total = 0.;
    for &held in runs {
        let train: Vec<(&[f64], f64)> = picked
            .iter()
            .filter(|r| r.0 != held)
            .map(|r| (&r.1[..], r.2))
            .collect();
        if train.is_empty() {
            continue;
        }
        let fit = Fit::new(&train);
        total += picked
            .iter()
            .filter(|r| r.0 == held)
            .map(|r| (r.2 - fit.predict(&r.1)).powi(2))
            .sum::<f64>();
    }
    total / rows.len().max(1) as f64
}

/// Compare nested prewar predictors on identical wars without nation or pair effects.
fn operational_check(raw: &[Bout]) -> Vec<Option<[f64; 5]>> {
    use rayon::prelude::*;
    (0..K)
        .into_par_iter()
        .map(|o| {
            let rows: Vec<_> = raw
                .iter()
                .filter_map(|b| Some((b.run, full_row(b), b.outcomes[o]?)))
                .collect();
            let runs: Vec<_> = rows
                .iter()
                .map(|x| x.0)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if runs.len() < 2 {
                return None;
            }
            let width = rows[0].1.len();
            let first_new = width - 6 - 6;
            let ic = S + C_MAT - 1;
            let score = |n: usize| {
                let cols: Vec<_> = (0..width)
                    .filter(|&j| {
                        (j != ic || n > 0)
                            && (j < first_new
                                || j >= first_new + 6
                                || j < first_new + n.saturating_sub(1))
                    })
                    .collect();
                held_out_error(&rows, &runs, &cols)
            };
            Some([
                rows.len() as f64,
                score(0usize),
                score(2),
                score(5),
                score(7),
            ])
        })
        .collect()
}

/// How much better a forecast gets with every quality measure added to who started it and the
/// sizes, and how much worse it gets with each one left out again, all on held-out runs. A measure
/// that only repeats another one costs little to leave out.
fn print_combined(bouts: &[Bout], runs: &[usize]) -> Vec<[Option<f64>; K]> {
    use rayon::prelude::*;
    let base_len = S + C_MAT;
    let width = base_len + COMBINED.len();
    let all: Vec<usize> = (0..width).collect();
    let selection: Vec<usize> = (0..base_len).collect();
    let results: Vec<Option<(f64, f64, Vec<f64>)>> = (0..K)
        .into_par_iter()
        .map(|o| {
            let rows: Vec<(usize, Vec<f64>, f64)> = bouts
                .iter()
                .skip(1)
                .step_by(2)
                .filter_map(|b| Some((b.run, combined_row(b), b.outcomes[o]?)))
                .collect();
            if rows.len() < 20 {
                return None;
            }
            let base = held_out_error(&rows, runs, &selection);
            let full = held_out_error(&rows, runs, &all);
            let without: Vec<f64> = (base_len..width)
                .into_par_iter()
                .map(|c| {
                    let cols: Vec<usize> = all.iter().copied().filter(|&x| x != c).collect();
                    held_out_error(&rows, runs, &cols) - full
                })
                .collect();
            Some((base, full, without))
        })
        .collect();
    println!("  Combined forecast on held-out runs: mean squared error with who started it and sizes plus border terrain, with every quality measure as well, and how much it rises (x10,000) when each measure is left out again");
    let heads: Vec<String> = OUTCOMES.iter().map(|o| format!("  {o:>20}")).collect();
    println!("    {:<24} {}", "", heads.join(""));
    let cell = |o: usize, text: String| format!("  {text:>w$}", w = OUTCOMES[o].len().max(20));
    let line = |label: &str, f: &dyn Fn(&(f64, f64, Vec<f64>)) -> String| {
        let cells: Vec<String> = (0..K)
            .map(|o| cell(o, results[o].as_ref().map_or("-".to_string(), |r| f(r))))
            .collect();
        println!("    {label:<24} {}", cells.join(""));
    };
    line("sizes and terrain", &|r| format!("{:.4}", r.0));
    line("with all quality", &|r| format!("{:.4}", r.1));
    for (i, &q) in COMBINED.iter().enumerate() {
        if in_use(q) {
            line(&quality_name(q), &|r| format!("{:+.1}", 1e4 * r.2[i]));
        }
    }
    (0..COMBINED.len() + 2)
        .map(|row| {
            std::array::from_fn(|o| {
                results[o].as_ref().map(|r| match row {
                    0 => r.0,
                    1 => r.1,
                    _ => r.2[row - 2],
                })
            })
        })
        .collect()
}

/// A war that says something about strategy: the stronger side's deployed IC at most twice the
/// other's, and not over within a month of starting.
fn telling(b: &Bout) -> bool {
    b.selection[4].abs() <= 2f64.ln() && b.ended.is_none_or(|d| d > 31)
}

/// How much more each year of start date counts than the one before, tried when fitting the
/// selected forecast.
const YEAR_GROWTH: [f64; 4] = [1., 1.25, 1.5, 2.];

struct Row {
    run: usize,
    x: Vec<f64>,
    y: f64,
    year: i64,
    telling: bool,
    single: bool,
}

/// Mean squared error on the telling wars of the runs in `scored`, each of up to five groups of
/// those runs scored by a fit on every other row in `rows`, with each training war weighted by its
/// start year.
fn telling_error(rows: &[&Row], scored: &[usize], cols: &[usize], growth: f64) -> Option<f64> {
    forecast_errors(rows, scored, cols, growth, false)[0]
}

fn forecast_errors(
    rows: &[&Row],
    scored: &[usize],
    cols: &[usize],
    growth: f64,
    breakdown: bool,
) -> [Option<f64>; 4] {
    let Some(first) = rows.iter().map(|r| r.year).min() else {
        return [None; 4];
    };
    let mut errors = [(0., 0usize); 4];
    for held in groups(scored) {
        if !rows
            .iter()
            .any(|r| (breakdown || r.telling) && held.contains(&r.run))
        {
            continue;
        }
        let picked: Vec<(Vec<f64>, f64, f64)> = rows
            .iter()
            .filter(|r| !held.contains(&r.run))
            .map(|r| {
                (
                    cols.iter().map(|&c| r.x[c]).collect(),
                    r.y,
                    growth.powi((r.year - first) as i32),
                )
            })
            .collect();
        if picked.is_empty() {
            continue;
        }
        let train: Vec<(&[f64], f64, f64)> =
            picked.iter().map(|(x, y, w)| (&x[..], *y, *w)).collect();
        let fit = Fit::weighted(&train, 0.02);
        for r in rows
            .iter()
            .filter(|r| held.contains(&r.run) && (breakdown || r.telling))
        {
            let x: Vec<f64> = cols.iter().map(|&c| r.x[c]).collect();
            let error = (r.y - fit.predict(&x)).powi(2);
            for (slot, include) in errors
                .iter_mut()
                .zip([r.telling, true, r.single, !r.single])
            {
                if include {
                    slot.0 += error;
                    slot.1 += 1;
                }
            }
        }
    }
    errors.map(|(total, count)| (count > 0).then(|| total / count as f64))
}

/// The year weighting and quality measures that forecast the telling wars best: the weighting
/// is chosen with every measure in, then measures are left out one at a time, each time the one
/// whose leaving out helps most, until leaving out any other would make it worse.
fn choose(rows: &[&Row], runs: &[usize]) -> Option<(f64, Vec<usize>, f64)> {
    use rayon::prelude::*;
    let base: Vec<usize> = (0..S + C_MAT).collect();
    let with = |kept: &[usize]| base.iter().chain(kept).copied().collect::<Vec<usize>>();
    let mut kept: Vec<usize> = (S + C_MAT..S + C_MAT + COMBINED.len()).collect();
    let (growth, mut best) = YEAR_GROWTH
        .par_iter()
        .filter_map(|&g| Some((g, telling_error(rows, runs, &with(&kept), g)?)))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    loop {
        let Some((i, e)) = (0..kept.len())
            .into_par_iter()
            .filter_map(|i| {
                let mut fewer = kept.clone();
                fewer.remove(i);
                Some((i, telling_error(rows, runs, &with(&fewer), growth)?))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        if e >= best {
            break;
        }
        best = e;
        kept.remove(i);
    }
    Some((growth, kept, best))
}

/// For each outcome, the forecast from who started it and the sizes plus only the quality
/// measures that make it better on the telling wars, with later wars counting for more if that
/// forecasts them better. The selection is checked by choosing it on half the runs and scoring it
/// on the other half, as choosing and scoring on the same runs flatters it.
fn print_selected(bouts: &[Bout], runs: &[usize]) -> Vec<serde_json::Value> {
    use rayon::prelude::*;
    let base: Vec<usize> = (0..S + C_MAT).collect();
    let everything: Vec<usize> = (0..S + C_MAT + COMBINED.len()).collect();
    let halves: [Vec<usize>; 2] = [0, 1].map(|h| {
        runs.iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == h)
            .map(|(_, &r)| r)
            .collect()
    });
    let results: Vec<Option<serde_json::Value>> = (0..K)
        .into_par_iter()
        .map(|o| {
            let rows: Vec<Row> = bouts
                .iter()
                .skip(1)
                .step_by(2)
                .filter_map(|b| {
                    Some(Row {
                        run: b.run,
                        x: combined_row(b),
                        y: b.outcomes[o]?,
                        year: b.year,
                        telling: telling(b),
                        single: b.single,
                    })
                })
                .collect();
            let all: Vec<&Row> = rows.iter().collect();
            let wars = all.iter().filter(|r| r.telling).count();
            if wars < 20 || halves.iter().any(|half| half.len() < 2) {
                return None;
            }
            let (growth, kept, chosen) = choose(&all, runs)?;
            let mut checked = (0., 0.);
            for h in 0..2 {
                let own: Vec<&Row> = rows
                    .iter()
                    .filter(|r| halves[h].contains(&r.run))
                    .collect();
                let other = &halves[1 - h];
                let (g, k, _) = choose(&own, &halves[h])?;
                let cols: Vec<usize> = base.iter().chain(&k).copied().collect();
                let n = rows.iter().filter(|r| r.telling && other.contains(&r.run)).count() as f64;
                checked.0 += telling_error(&all, other, &cols, g)? * n;
                checked.1 += n;
            }
            let cols: Vec<usize> = base.iter().chain(&kept).copied().collect();
            let [sizes, all_sizes, single_sizes, coalition_sizes] =
                forecast_errors(&all, runs, &base, 1., true);
            let [_, all_wars, single, coalition] =
                forecast_errors(&all, runs, &cols, growth, true);
            Some(serde_json::json!({
                "wars": wars,
                "growth": growth,
                "kept": kept.iter().map(|&c| quality_label(COMBINED[c - S - C_MAT]).0).collect::<Vec<_>>(),
                "dropped": (S + C_MAT..S + C_MAT + COMBINED.len()).filter(|c| !kept.contains(c) && in_use(COMBINED[c - S - C_MAT])).map(|c| quality_label(COMBINED[c - S - C_MAT]).0).collect::<Vec<_>>(),
                "sizes": sizes,
                "every": telling_error(&all, runs, &everything, 1.),
                "chosen": chosen,
                "checked": checked.0 / checked.1.max(1.),
                "allWars": all_wars,
                "allWarsSizes": all_sizes,
                "singleWars": rows.iter().filter(|r| r.single).count(),
                "coalitionWars": rows.iter().filter(|r| !r.single).count(),
                "single": [single_sizes, single],
                "coalition": [coalition_sizes, coalition],
            }))
        })
        .collect();
    println!("  Selected forecast for telling wars (deployed IC within twice the other's, not over within a month): mean squared error on those wars with sizes only, every measure, the selected measures, and the selection chosen on half the runs and scored on the other half");
    println!(
        "    {:<41} {:>5} {:>7} {:>7} {:>8} {:>8} {:>8}   {}",
        "outcome", "wars", "sizes", "every", "selected", "checked", "per year", "measures kept"
    );
    for (o, r) in results.iter().enumerate() {
        let Some(r) = r else { continue };
        let f = |k: &str| r[k].as_f64().map_or("-".into(), |v| format!("{v:.4}"));
        let kept: Vec<&str> = r["kept"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .collect();
        println!(
            "    {:<41} {:>5} {:>7} {:>7} {:>8} {:>8} {:>7.2}x   {}",
            OUTCOMES[o],
            r["wars"],
            f("sizes"),
            f("every"),
            f("chosen"),
            f("checked"),
            r["growth"].as_f64().unwrap_or(1.),
            kept.join(", ")
        );
    }
    println!("  The same on all wars, split into wars with a single opponent throughout and coalition wars: mean squared error with sizes only, then with the selected measures");
    println!(
        "    {:<41} {:>7} {:>8} {:>8} {:>10} {:>9} {:>9}",
        "outcome", "single", "sizes", "selected", "coalition", "sizes", "selected"
    );
    for (o, r) in results.iter().enumerate() {
        let Some(r) = r else { continue };
        let f = |k: &str, i: usize| r[k][i].as_f64().map_or("-".into(), |v| format!("{v:.4}"));
        println!(
            "    {:<41} {:>7} {:>8} {:>8} {:>10} {:>9} {:>9}",
            OUTCOMES[o],
            r["singleWars"],
            f("single", 0),
            f("single", 1),
            r["coalitionWars"],
            f("coalition", 0),
            f("coalition", 1)
        );
    }
    results
        .into_iter()
        .map(|r| r.unwrap_or(serde_json::Value::Null))
        .collect()
}

/// What the expectation from selection alone gets right, against calling every war even.
fn print_fit(bouts: &[Bout], expect: &[[Option<f64>; K]]) {
    println!("  Held-out fit of the expectation, mean squared error (lower is better)");
    println!(
        "    {:<41} {:>6} {:>8} {:>9}   effect per sd: {}",
        "outcome",
        "wars",
        "even",
        "expected",
        SELECTION.join(", ")
    );
    for o in 0..K {
        let rows: Vec<(f64, f64)> = bouts
            .iter()
            .zip(expect)
            .filter_map(|(b, e)| Some((b.outcomes[o]?, e[o]?)))
            .collect();
        if rows.is_empty() {
            continue;
        }
        let n = rows.len() as f64;
        let even = rows.iter().map(|(y, _)| (y - 0.5).powi(2)).sum::<f64>() / n;
        let fitted = rows.iter().map(|(y, p)| (y - p).powi(2)).sum::<f64>() / n;
        let all: Vec<(&[f64], f64)> = bouts
            .iter()
            .filter_map(|b| Some((&b.selection[..], b.outcomes[o]?)))
            .collect();
        let fit = Fit::new(&all);
        let effects: Vec<String> = fit.beta.iter().map(|b| format!("{b:+.2}")).collect();
        println!(
            "    {:<41} {:6} {:8.4} {:9.4}   {}",
            OUTCOMES[o],
            rows.len() / 2,
            even,
            fitted,
            effects.join(" ")
        );
    }
}

/// Whether army quality lines up with doing better than expected.
fn print_quality(bouts: &[Bout], expect: &[[Option<f64>; K]], runs: &[usize]) {
    println!("  Army quality against overperformance: Pearson r, wars, 95% interval over runs");
    for (label, fresh_only) in [("all", false), ("prewar save <=31 days old", true)] {
        println!("    {label}");
        for o in 0..K {
            let mut cells = Vec::new();
            for q in 0..QUALITY.len() {
                let pairs_in = |picked: &[usize]| -> Vec<(f64, f64)> {
                    picked
                        .iter()
                        .flat_map(|r| bouts.iter().zip(expect).filter(move |(b, _)| b.run == *r))
                        .filter(|(b, _)| !fresh_only || b.fresh)
                        .filter_map(|(b, e)| Some((b.quality[q]?, b.outcomes[o]? - e[o]?)))
                        .collect()
                };
                let pairs = pairs_in(runs);
                let cell = match pearson(&pairs) {
                    Some(r) => {
                        let ci = run_interval(runs, |picked| pearson(&pairs_in(picked)))
                            .map_or(String::new(), |(lo, hi)| format!(" [{lo:+.2},{hi:+.2}]"));
                        format!("{:<10} {r:+.3} n={}{ci}", quality_name(q), pairs.len() / 2)
                    }
                    None => format!("{:<10} n/a", quality_name(q)),
                };
                cells.push(cell);
            }
            println!("      {}", OUTCOMES[o]);
            for cell in cells {
                println!("        {cell}");
            }
        }
    }
}

/// Mean overperformance of every nation or army type with enough wars, best first.
fn print_groups(
    label: &str,
    bouts: &[Bout],
    expect: &[[Option<f64>; K]],
    key: impl Fn(&Bout) -> &str,
) {
    struct Group {
        wars: usize,
        runs: BTreeSet<usize>,
        sums: [(f64, f64, usize); K],
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for (b, e) in bouts.iter().zip(expect) {
        let g = groups.entry(key(b).to_string()).or_insert(Group {
            wars: 0,
            runs: BTreeSet::new(),
            sums: [(0., 0., 0); K],
        });
        g.wars += 1;
        g.runs.insert(b.run);
        for o in 0..K {
            if let (Some(y), Some(p)) = (b.outcomes[o], e[o]) {
                g.sums[o].0 += y;
                g.sums[o].1 += p;
                g.sums[o].2 += 1;
            }
        }
    }
    let mut list: Vec<(String, Group)> = groups.into_iter().filter(|(_, g)| g.wars >= 3).collect();
    let over = |g: &Group, o: usize| {
        let (y, p, n) = g.sums[o];
        (n > 0).then(|| 100. * (y - p) / n as f64)
    };
    list.sort_by(|a, b| {
        over(&b.1, 0)
            .unwrap_or(f64::NEG_INFINITY)
            .total_cmp(&over(&a.1, 0).unwrap_or(f64::NEG_INFINITY))
    });
    println!("  By {label} (3 or more wars), actual minus expected share in percentage points (wars with that outcome), best equipment damage first");
    let heads: Vec<String> = OUTCOMES.iter().map(|o| format!("  {o:>20}")).collect();
    println!(
        "    {label:<24} {:>5} {:>5} {}",
        "wars",
        "runs",
        heads.join("")
    );
    for (name, g) in &list {
        let cells: Vec<String> = (0..K)
            .map(|o| match over(g, o) {
                Some(v) => format!(
                    "  {:>w$} ({:>4})",
                    format!("{v:+.1}"),
                    g.sums[o].2,
                    w = OUTCOMES[o].len().max(20) - 7
                ),
                None => format!("  {:>w$}", "-", w = OUTCOMES[o].len().max(20)),
            })
            .collect();
        println!(
            "    {name:<24} {:>5} {:>5} {}",
            g.wars,
            g.runs.len(),
            cells.join("")
        );
    }
}

/// Each infantry line against the other lines the same nation picked in other runs or at other
/// times: how far its wars' overperformance was from that nation's mean, averaged over the nations
/// that fought under more than one line. This leaves out how good the nation is anyway.
fn print_within_nation(bouts: &[Bout], expect: &[[Option<f64>; K]]) {
    println!("  Infantry line within each nation that used more than one, mean points from that nation's own mean (wars, nations)");
    let mut by_nation: BTreeMap<&str, Vec<(&str, usize, f64)>> = BTreeMap::new();
    for (b, e) in bouts.iter().zip(expect) {
        for o in 0..K {
            if let (Some(y), Some(p)) = (b.outcomes[o], e[o]) {
                by_nation
                    .entry(&b.tags[0])
                    .or_default()
                    .push((&b.lines[0], o, 100. * (y - p)));
            }
        }
    }
    let mut sums: BTreeMap<&str, [(f64, usize, BTreeSet<&str>); K]> = BTreeMap::new();
    for (nation, rows) in &by_nation {
        let used: BTreeSet<&str> = rows.iter().map(|r| r.0).collect();
        if used.len() < 2 {
            continue;
        }
        for o in 0..K {
            let own: Vec<&(&str, usize, f64)> = rows.iter().filter(|r| r.1 == o).collect();
            if own.is_empty() {
                continue;
            }
            let mean = own.iter().map(|r| r.2).sum::<f64>() / own.len() as f64;
            for r in own {
                let s = &mut sums
                    .entry(r.0)
                    .or_insert_with(|| std::array::from_fn(|_| (0., 0, BTreeSet::new())))[o];
                s.0 += r.2 - mean;
                s.1 += 1;
                s.2.insert(nation);
            }
        }
    }
    if sums.is_empty() {
        println!("    no nation fought under more than one infantry line");
        return;
    }
    let heads: Vec<String> = OUTCOMES.iter().map(|o| format!("  {o:>20}")).collect();
    println!("    {:<24} {}", "infantry line", heads.join(""));
    for (line, s) in &sums {
        let cells: Vec<String> = (0..K)
            .map(|o| {
                let (total, n, nations) = &s[o];
                let w = OUTCOMES[o].len().max(20);
                if *n == 0 {
                    format!("  {:>w$}", "-")
                } else {
                    format!(
                        "  {:>w$}",
                        format!("{:+.1} ({n}, {})", total / *n as f64, nations.len())
                    )
                }
            })
            .collect();
        println!("    {line:<24} {}", cells.join(""));
    }
}

/// The English `.yml` files under a folder and its subfolders.
fn yml_files(folder: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            yml_files(&path, out);
        } else if path.to_string_lossy().ends_with("_l_english.yml") {
            out.push(path);
        }
    }
}

/// Each tag's name: the one its `TAG_<ideology>` localisation gives most often, or else the
/// name in the file `common/country_tags` points at.
fn nation_names(tags: &BTreeSet<&str>) -> BTreeMap<String, String> {
    use crate::files::in_mod;
    let mut ideologies = BTreeSet::new();
    for file in crate::files::list_files(&in_mod(&["common", "ideologies"])) {
        if let Ok(parsed) = crate::pdx::parse_shared(&file) {
            for top in &parsed.nodes {
                if let Some(block) = top.as_block() {
                    ideologies.extend(block.nodes.iter().map(|n| n.key.clone()));
                }
            }
        }
    }
    let key = regex::Regex::new(r#"(?m)^\s*([A-Z0-9]{3})_([a-z_]+):\d*\s*"([^"]+)""#).unwrap();
    let mut counts: BTreeMap<&str, BTreeMap<String, usize>> = BTreeMap::new();
    let mut files = Vec::new();
    yml_files(&in_mod(&["localisation", "english"]), &mut files);
    for file in files {
        let Ok(text) = crate::files::read(&file) else {
            continue;
        };
        for c in key.captures_iter(&text) {
            if let Some(tag) = tags.get(&c[1]) {
                if ideologies.contains(&c[2]) {
                    *counts
                        .entry(tag)
                        .or_default()
                        .entry(c[3].to_string())
                        .or_default() += 1;
                }
            }
        }
    }
    let mut names = BTreeMap::new();
    for file in crate::files::list_files(&in_mod(&["common", "country_tags"])) {
        let Ok(parsed) = crate::pdx::parse_shared(&file) else {
            continue;
        };
        for node in &parsed.nodes {
            let Some(path) = node.as_text() else { continue };
            if !tags.contains(node.key.as_str()) {
                continue;
            }
            let stem = path.trim_matches('"').rsplit('/').next().unwrap_or("");
            let stem = stem.trim_end_matches(".txt");
            if let Some((_, name)) = stem.split_once(" - ") {
                names.insert(node.key.clone(), name.trim().to_string());
            }
        }
    }
    for (tag, found) in counts {
        if let Some((name, _)) = found
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        {
            names.insert(tag.to_string(), name);
        }
    }
    names
}

/// A flag's pixels as width, height and its RGBA bytes in base64, rows from the top, which the
/// page draws into a picture. Reads the uncompressed and run-length kinds of TGA, 24 or 32 bits.
/// Rounds every fractional number to four significant digits, the most any chart shows, to keep
/// the pages small.
fn rounded(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(x) = n.as_f64().filter(|x| x.is_finite() && x.fract() != 0.) {
                let scale = 10f64.powi(3 - x.abs().log10().floor() as i32);
                if let Some(r) = serde_json::Number::from_f64((x * scale).round() / scale) {
                    *n = r;
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(rounded),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(rounded),
        _ => {}
    }
}

fn flag_pixels(file: &std::path::Path) -> Option<(usize, usize, String)> {
    let data = std::fs::read(file).ok()?;
    let header = data.get(..18)?;
    let (kind, width, height, bits, descriptor) = (
        header[2],
        u16::from_le_bytes([header[12], header[13]]) as usize,
        u16::from_le_bytes([header[14], header[15]]) as usize,
        header[16],
        header[17],
    );
    let size = match bits {
        24 => 3,
        32 => 4,
        _ => return None,
    };
    let mut bytes = data.get(18 + header[0] as usize..)?.iter();
    let pixel = |bytes: &mut std::slice::Iter<u8>| -> Option<[u8; 4]> {
        let p: Vec<u8> = bytes.by_ref().take(size).copied().collect();
        (p.len() == size).then(|| [p[2], p[1], p[0], if size == 4 { p[3] } else { 255 }])
    };
    let mut pixels: Vec<[u8; 4]> = Vec::with_capacity(width * height);
    match kind {
        2 => {
            while pixels.len() < width * height {
                pixels.push(pixel(&mut bytes)?);
            }
        }
        10 => {
            while pixels.len() < width * height {
                let packet = *bytes.next()?;
                let count = (packet & 0x7f) as usize + 1;
                if packet & 0x80 != 0 {
                    let p = pixel(&mut bytes)?;
                    pixels.extend(std::iter::repeat(p).take(count));
                } else {
                    for _ in 0..count {
                        pixels.push(pixel(&mut bytes)?);
                    }
                }
            }
            pixels.truncate(width * height);
        }
        _ => return None,
    }
    if descriptor & 0x20 == 0 {
        pixels = pixels.chunks(width).rev().flatten().copied().collect();
    }
    let raw: Vec<u8> = pixels.into_iter().flatten().collect();
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(raw.len() * 4 / 3 + 4);
    for chunk in raw.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            text.push(if i <= chunk.len() {
                ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    Some((width, height, text))
}

/// Writes the report's charts as pages that open in a browser: the results to the first
/// path and how the forecast is built to the second.
fn write_charts(
    pages: [Option<&std::path::Path>; 2],
    depletion: &[(usize, [f64; 6])],
    air_samples: &[[f64; 7]; 5],
    bouts: &[Bout],
    runs: usize,
    combined: &[[Option<f64>; K]],
    selected: &[serde_json::Value],
    terrain: &[Option<(usize, f64, f64)>; K],
    ratings: &[crate::ratings::Table],
    raw: &[Bout],
    predictions: &(
        Vec<[Option<crate::ratings::Forecast>; K]>,
        Vec<[Option<crate::ratings::Check>; K]>,
    ),
) -> std::io::Result<()> {
    let rows: Vec<serde_json::Value> = bouts
        .iter()
        .enumerate()
        .map(|(i, b)| {
            serde_json::json!({
                "t": b.tags,
                "army": b.armies,
                "plan": b.plans,
                "kind": b.kinds,
                "mix": b.mix.clone().map(|m| m.into_iter().map(|(u, w, ic)| serde_json::json!([u, (w * 1000.).round() / 1000., (ic * 1000.).round() / 1000.])).collect::<Vec<_>>()),
                "line": b.lines,
                "year": b.year,
                "divs": b.divisions,
                "sizes": b.sizes.map(|s| s.map(|v| (v * 10.).round() / 10.)),
                "ended": b.ended,
                "retained": b.retained,
                "after": b.after,
                "victor": b.victor,
                "duration": b.duration,
                "event": b.event,
                "expectedDays": survival::expected(raw,&raw[i/2]),
                "check": if i%2==1{predictions.1[i/2]}else{predictions.1[i/2].map(|v|v.map(crate::ratings::Check::reverse))},
                "ic": b.selection[4],
                "run": b.run,
                "fresh": b.fresh,
                "single": b.single,
                "leaders": b.leaders,
                "against": b.against.map(|side| side.map(|v| v.map(|x| (x * 10.).round() / 10.))),
                "dealt": b.dealt.map(|s| s.map(|v| v.map(|v| v.round()))),
                "members": if i % 2 == 1 { b.members.clone() } else { [Vec::new(), Vec::new()] },
                "sustain": if i % 2 == 1 { b.sustain.as_slice() } else { &[] },
                "timeline": if i % 2 == 1 { b.timeline.iter().map(|p| p.map(|v| v.round())).collect() } else { Vec::new() },
                "alliance": b.alliance.map(|s| s.map(|v| (v * 10.).round() / 10.)),
                "hasBorder": b.terrain_known || b.quality[12].is_some(),
                "first": i % 2 == 1,
                "started": b.selection[0] > 0.,
                "q": b.quality,
                "raw":if i%2==1{raw[i/2].outcomes}else{raw[i/2].outcomes.map(|v|v.map(|y|1.-y))},
                "pred":if i%2==1{predictions.0[i/2]}else{predictions.0[i/2].map(|v|v.map(crate::ratings::Forecast::reverse))},
            })
        })
        .collect();
    let tags: BTreeSet<&str> = bouts
        .iter()
        .flat_map(|b| b.tags.iter().map(String::as_str))
        .collect();
    let data = serde_json::json!({
        "airSamples": air_samples,
        "operationalCheck": if pages[1].is_some() { operational_check(raw) } else { Vec::new() },
        "depletion": depletion,
        "names": nation_names(&tags),
        "runLabels": crate::validation::run_labels(),
        "flags": crate::validation::common_flags()
            .into_iter()
            .filter(|(tag, _)| tags.contains(tag.as_str()))
            .filter_map(|(tag, file)| {
                let path = crate::files::in_mod(&["gfx", "flags", "medium", &format!("{file}.tga")]);
                flag_pixels(&path).map(|(w, h, data)| (tag, serde_json::json!([w, h, data])))
            })
            .collect::<serde_json::Map<String, serde_json::Value>>(),
        "ratings":ratings,
        "terrain":terrain,
        "known":bouts.iter().filter(|b|b.terrain_known).count()/2,
        "wars": bouts.len() / 2,
        "runs": runs,
        "quality": (0..Q).map(quality_label).collect::<Vec<_>>(),
        "outcomes": OUTCOMES,
        "formulas": FORMULAS,
        "rows": rows,
        "combined": {
            "measures": COMBINED.map(|q| quality_label(q).0),
            "rows": combined,
            "selected": selected,
        },
    });
    let mut data = data;
    rounded(&mut data);
    let results = data.to_string();
    if let Some(rows) = data.get_mut("rows").and_then(|r| r.as_array_mut()) {
        for row in rows {
            for (field, empty) in [
                ("timeline", serde_json::json!([])),
                ("sustain", serde_json::json!([])),
                ("members", serde_json::json!([[], []])),
                ("mix", serde_json::json!([[], []])),
            ] {
                row[field] = empty;
            }
        }
    }
    let forecast = data.to_string();
    for ((path, kind), data) in pages
        .into_iter()
        .zip(["results", "forecast"])
        .zip([results, forecast])
    {
        if let Some(path) = path {
            let page = include_str!("charts.html")
                .replace("/*DATA*/", &data)
                .replace("/*PAGE*/", kind)
                .replace(
                    "<title>Overperformance</title>",
                    if kind == "forecast" {
                        "<title>Overperformance: how the forecast is built</title>"
                    } else {
                        "<title>Overperformance</title>"
                    },
                );
            std::fs::write(path, page)?;
            println!("  Charts written to {}", path.display());
        }
    }
    Ok(())
}

/// How noisy one outcome's shares are: a share from a volume v strays from the war's true share
/// by `scale / v^power` squared on average, and true shares spread from even by `spread`.
#[derive(Clone, Copy)]
pub(crate) struct Noise {
    power: f64,
    scale: f64,
    spread: f64,
}

impl Noise {
    /// How much a share from this volume counts, against the spread of true shares.
    fn weight(&self, volume: f64) -> f64 {
        self.spread / (self.spread + self.scale * volume.max(1e-9).powf(-self.power))
    }

    /// The volume at which a share counts half.
    fn half_at(&self) -> f64 {
        (self.scale / self.spread).powf(1. / self.power)
    }
}

/// For each outcome, the noise measured from wars split where their running totals reached half:
/// a war one side truly dominates stays one-sided in both halves, while noise does not repeat.
/// The squared gap between the halves is fitted as drift + scale * (v1^-power + v2^-power), the
/// drift taking up how wars change as they go on, with the power that fits best.
fn noise_levels(bouts: &[Bout]) -> [Option<Noise>; K] {
    std::array::from_fn(|o| {
        let rows: Vec<(f64, f64, f64)> = bouts
            .iter()
            .filter_map(|b| {
                let [(s1, v1), (s2, v2)] = b.halves[o]?;
                (v1 > 0. && v2 > 0.).then_some((v1, v2, (s1 - s2).powi(2)))
            })
            .collect();
        if rows.len() < 20 {
            return None;
        }
        let n = rows.len() as f64;
        let my = rows.iter().map(|r| r.2).sum::<f64>() / n;
        let mut best: Option<(f64, f64, f64)> = None;
        for power in [0.25, 0.5, 0.75, 1., 1.25, 1.5] {
            let x: Vec<f64> = rows
                .iter()
                .map(|r| r.0.powf(-power) + r.1.powf(-power))
                .collect();
            let mx = x.iter().sum::<f64>() / n;
            let xx: f64 = x.iter().map(|x| (x - mx).powi(2)).sum();
            let xy: f64 = x
                .iter()
                .zip(&rows)
                .map(|(x, r)| (x - mx) * (r.2 - my))
                .sum();
            let scale = xy / xx;
            let drift = (my - scale * mx).max(0.);
            if scale <= 0. {
                continue;
            }
            let error: f64 = x
                .iter()
                .zip(&rows)
                .map(|(x, r)| (r.2 - drift - scale * x).powi(2))
                .sum();
            if best.is_none_or(|b| error < b.2) {
                best = Some((power, scale, error));
            }
        }
        let (power, scale, _) = best?;
        let whole: Vec<f64> = bouts
            .iter()
            .filter_map(|b| {
                let v = b.volume[o].filter(|v| *v > 0.)?;
                Some((b.outcomes[o]? - 0.5).powi(2) - scale * v.powf(-power))
            })
            .collect();
        let spread = whole.iter().sum::<f64>() / whole.len().max(1) as f64;
        (spread > 0.).then_some(Noise {
            power,
            scale,
            spread,
        })
    })
}

/// Pulls each share towards even by its outcome's noise volume, so a war with little fighting
/// counts for little and a large one almost as it was.
fn blend(found: &[Bout], noise: &[Option<Noise>; K]) -> Vec<Bout> {
    found
        .iter()
        .map(|b| {
            let mut b = b.clone();
            for o in 0..K {
                if let (Some(noise), Some(share)) = (noise[o], b.outcomes[o]) {
                    let w = noise.weight(b.volume[o].unwrap_or(0.));
                    b.outcomes[o] = Some(0.5 + (share - 0.5) * w);
                }
            }
            b
        })
        .collect()
}

/// Prints the report and writes the results page to `charts` and the forecasting page to
/// `forecasting`. Asked for the results page alone, it leaves out the checks that only the
/// forecasting page shows.
pub fn report(
    found: &[Bout],
    charts: Option<&std::path::Path>,
    forecasting: Option<&std::path::Path>,
    depletion: &[(usize, [f64; 6])],
    air_samples: &[[f64; 7]; 5],
) {
    let checks = forecasting.is_some() || charts.is_none();
    let runs: Vec<usize> = found
        .iter()
        .map(|b| b.run)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    println!();
    println!("Overperformance: each side's result minus what who started it, manpower, factories, divisions, deployed IC and border terrain predicted, fitted with its run left out.");
    if runs.len() < 2 {
        println!("  Needs wars from at least two runs.");
        return;
    }
    println!(
        "  Complete prewar terrain for {} of {} wars",
        found.iter().filter(|b| b.terrain_known).count(),
        found.len()
    );
    println!("  Raw held-out MSE before shrinkage: sizes, sizes plus terrain, gain");
    let mut terrain = [None; K];
    for o in 0..K {
        let rows: Vec<_> = found
            .iter()
            .filter_map(|b| Some((b.run, b.selection.to_vec(), b.outcomes[o]?)))
            .collect();
        if rows.len() < 20 || rows.iter().all(|r| r.0 == rows[0].0) {
            continue;
        }
        let base = held_out_error(&rows, &runs, &[0, 1, 2, 3, 4]);
        let full = held_out_error(&rows, &runs, &[0, 1, 2, 3, 4, 5, 6]);
        terrain[o] = Some((rows.len(), base, full));
        println!(
            "    {:<42} {:5} {:.6} {:.6} {:+.6}",
            OUTCOMES[o],
            rows.len(),
            base,
            full,
            base - full
        );
    }
    let ratings = crate::ratings::report(found);
    let noise = noise_levels(found);
    let named: Vec<String> = (0..K)
        .filter_map(|o| noise[o].map(|n| format!("{} {:.0}", OUTCOMES[o], n.half_at())))
        .collect();
    if !named.is_empty() {
        println!("  Shares pulled towards even by how noisy wars that size are, measured between each war's two halves. A war counts half at: {}.", named.join(", "));
    }
    let raw = found;
    let found = blend(found, &noise);
    let bouts: Vec<Bout> = found
        .iter()
        .flat_map(|b| [b.mirrored(), b.clone()])
        .collect();
    let expect = expected(&bouts, &runs);
    print_fit(&bouts, &expect);
    let (combined, selected) = if checks {
        print_quality(&bouts, &expect, &runs);
        (print_combined(&bouts, &runs), print_selected(&bouts, &runs))
    } else {
        (Vec::new(), Vec::new())
    };
    print_groups("nation", &bouts, &expect, |b| &b.tags[0]);
    print_groups("main battalion type", &bouts, &expect, |b| &b.armies[0]);
    print_groups("army plan", &bouts, &expect, |b| &b.plans[0]);
    print_groups("kind of nation", &bouts, &expect, |b| &b.kinds[0]);
    print_groups("infantry line", &bouts, &expect, |b| &b.lines[0]);
    print_within_nation(&bouts, &expect);
    if charts.is_some() || forecasting.is_some() {
        if let Err(e) = write_charts(
            [charts, forecasting],
            depletion,
            air_samples,
            &bouts,
            runs.len(),
            &combined,
            &selected,
            &terrain,
            &ratings,
            raw,
            &crate::ratings::forecasts(raw, &runs, forecasting.is_some()),
        ) {
            println!("  Couldn't write the charts: {e}");
        }
    }
    println!("  Few runs, and wars in one run share a history, so intervals are wide and groups with few runs say little.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_forecast_matches_separately_scored_subsets() {
        let mut rows: Vec<_> = (0..12)
            .map(|i| Row {
                run: i / 3,
                x: vec![1., (i % 3) as f64],
                y: i as f64 / 12.,
                year: 2275 + (i / 3) as i64,
                telling: i % 3 != 0,
                single: i % 2 == 0,
            })
            .collect();
        let runs = &[0, 1, 2, 3];
        let cols = &[0, 1];
        let errors = forecast_errors(&rows.iter().collect::<Vec<_>>(), runs, cols, 1.25, true);
        for (group, expected) in errors.into_iter().enumerate() {
            for r in &mut rows {
                r.telling = [r.telling, true, r.single, !r.single][group];
            }
            let refs: Vec<_> = rows.iter().collect();
            assert_eq!(telling_error(&refs, runs, cols, 1.25), expected);
        }
    }

    fn bout(run: usize, started: f64, won: f64) -> Bout {
        Bout {
            run,
            tags: ["AAA".into(), "BBB".into()],
            armies: ["x".into(), "y".into()],
            plans: ["x".into(), "y".into()],
            kinds: ["x".into(), "y".into()],
            mix: [Vec::new(), Vec::new()],
            lines: ["x".into(), "y".into()],
            year: 2275,
            divisions: [1, 1],
            duration: 0,
            event: false,
            ended: None,
            terrain_known: false,
            industry: [0.; 6],
            sizes: [[0.; 7]; 2],
            selection: [started, 0., 0., 0., 0., 0., 0.],
            context: [0.; C],
            quality: [None; Q],
            outcomes: [Some(won), None, None, None, None, None, None],
            volume: [None; K],
            halves: [None; K],
            fresh: true,
            single: true,
            leaders: true,
            against: [[None; 3]; 2],
            alliance: [[0.; 7]; 2],
            dealt: [[None; 2]; 2],
            prewar: Default::default(),
            operations: Vec::new(),
            start: 0,
            retained: [None; 2],
            after: [[None; 2]; 2],
            victor: None,
            sustain: Vec::new(),
            timeline: Vec::new(),
            members: [Vec::new(), Vec::new()],
        }
    }

    #[test]
    fn chart_forecasts_exclude_entire_held_campaign() {
        let mut wars = [
            bout(0, 1., 0.),
            bout(0, 1., 0.),
            bout(1, 1., 0.9),
            bout(2, 1., 0.7),
        ];
        let (scores, _) = crate::ratings::forecasts(&wars, &[0, 1, 2], true);
        let a = scores[0][0].unwrap();
        wars[1].outcomes[0] = Some(1.);
        let b = crate::ratings::forecasts(&wars, &[0, 1, 2], true).0[0][0].unwrap();
        assert_eq!([a.full, a.pre], [b.full, b.pre]);
        assert_eq!(a.material, b.material);
        assert!(a.full > 0.5 && a.material.unwrap() > 0.5);
        assert_eq!(a.reverse().elo, [a.elo[1], a.elo[0]]);
        assert!((a.full + a.reverse().full - 1.).abs() < 1e-10);
        assert!(crate::ratings::forecasts(&wars, &[0, 1, 2], false).0[0][0]
            .unwrap()
            .material
            .is_none());
        wars[0].tags[0] = "CCC".into();
        assert!(crate::ratings::forecasts(&wars, &[0, 1, 2], true).0[0][0].is_none());
    }

    #[test]
    fn swapping_sides_gives_the_other_forecast() {
        let rows = [([1., 0.5, 0., 0., 0.], 0.9), ([-1., -0.5, 0., 0., 0.], 0.1)];
        let rows: Vec<(&[f64], f64)> = rows.iter().map(|(x, y)| (&x[..], *y)).collect();
        let fit = Fit::new(&rows);
        let p = fit.predict(&[1., 0.2, 0., 0., 0.]);
        let q = fit.predict(&[-1., -0.2, 0., 0., 0.]);
        assert!((p + q - 1.).abs() < 1e-12);
        assert!(p > 0.5);
    }

    #[test]
    fn small_wars_are_pulled_towards_even() {
        let mut bouts = Vec::new();
        for i in 1..=60 {
            let v = i as f64 * 10.;
            let truth = if i % 2 == 0 { 0.7 } else { 0.3 };
            let gap = 1. / v.sqrt();
            let mut b = bout(0, 0., 0.);
            b.outcomes[0] = Some(truth);
            b.volume[0] = Some(v);
            b.halves[0] = Some([(truth + gap, v / 2.), (truth - gap, v / 2.)]);
            bouts.push(b);
        }
        let noise = noise_levels(&bouts)[0].unwrap();
        assert_eq!(noise.power, 1.);
        let small = Bout {
            volume: [Some(1.), None, None, None, None, None, None],
            ..bout(0, 0., 1.)
        };
        let large = Bout {
            volume: [Some(1e6), None, None, None, None, None, None],
            ..bout(0, 0., 1.)
        };
        let blended = blend(&[small, large], &noise_levels(&bouts));
        assert!(blended[0].outcomes[0].unwrap() < 0.6);
        assert!(blended[1].outcomes[0].unwrap() > 0.99);
    }

    #[test]
    fn a_defender_who_wins_overperforms() {
        let mut bouts = Vec::new();
        for run in 0..4 {
            for _ in 0..20 {
                bouts.push(bout(run, 1., 1.));
                bouts.push(bout(run, 1., 1.).mirrored());
            }
        }
        bouts.push(bout(0, -1., 1.));
        let expect = expected(&bouts, &[0, 1, 2, 3]);
        let last = expect.last().unwrap()[0].unwrap();
        assert!(last < 0.5);
        assert!(1. - last > 0.5);
    }
}
