//! Opponent-adjusted ratings for observed wars and campaign-held-out forecasts.
use crate::overperformance::{Bout, Fit};
use serde::Serialize;
use std::collections::BTreeSet;

/// One unmirrored comparison.
struct Game<'a> {
    run: usize,
    a: usize,
    b: usize,
    y: f64,
    x: &'a [f64],
}

struct Model {
    strength: Vec<f64>,
    component: Vec<usize>,
}

fn logistic(x: f64) -> f64 {
    1. / (1. + (-x).exp())
}
fn elo(x: f64) -> f64 {
    1500. + 400. * x / std::f64::consts::LN_10
}
impl Model {
    fn fit(n: usize, train: &[&Game]) -> Self {
        Self::offset_penalized(n, train, None, 1.)
    }
    fn offset_penalized(n: usize, train: &[&Game], base: Option<&Fit>, penalty: f64) -> Self {
        let offsets: Vec<_> = train
            .iter()
            .map(|g| base.map_or(0., |m| m.log_odds(g.x)))
            .collect();
        let mut edges = vec![Vec::new(); n];
        for g in train {
            edges[g.a].push(g.b);
            edges[g.b].push(g.a)
        }
        let mut component = vec![usize::MAX; n];
        for i in 0..n {
            if component[i] != usize::MAX {
                continue;
            }
            let mut todo = vec![i];
            component[i] = i;
            while let Some(a) = todo.pop() {
                for &b in &edges[a] {
                    if component[b] == usize::MAX {
                        component[b] = i;
                        todo.push(b)
                    }
                }
            }
        }
        let pen = penalty.max(1e-4);
        let mut strength = vec![0.; n];
        let mut grad = vec![0.; n];
        for _ in 0..500 {
            for (g_i, &s_i) in grad.iter_mut().zip(&strength) {
                *g_i = pen * s_i;
            }
            for (g, offset) in train.iter().zip(&offsets) {
                let err = logistic(offset + strength[g.a] - strength[g.b]) - g.y;
                grad[g.a] += err;
                grad[g.b] -= err;
            }
            let mut delta = 0f64;
            for i in 0..n {
                let step = grad[i] / (pen + 0.5 * edges[i].len() as f64);
                strength[i] -= step;
                delta = delta.max(step.abs());
            }
            if delta < 1e-9 {
                break;
            }
        }
        Self {
            strength,
            component,
        }
    }
    fn tuned_penalty(n: usize, train: &[&Game], base: Option<&Fit>) -> f64 {
        let runs: Vec<usize> = train
            .iter()
            .map(|g| g.run)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if runs.len() < 2 {
            return 1.;
        }
        let big: Vec<usize> = runs
            .iter()
            .copied()
            .filter(|&r| train.iter().filter(|g| g.run == r).count() >= 10)
            .collect();
        let folds = if big.len() >= 2 { &big } else { &runs };
        let mut best = (1., f64::INFINITY);
        for pen in [0.5, 1.0, 2.0] {
            let mut sq = 0.;
            let mut cnt = 0usize;
            for held in crate::overperformance::groups(folds) {
                let sub: Vec<&Game> = train
                    .iter()
                    .copied()
                    .filter(|g| !held.contains(&g.run))
                    .collect();
                if sub.is_empty() {
                    continue;
                }
                let m = Self::offset_penalized(n, &sub, base, pen);
                for g in train.iter().filter(|g| held.contains(&g.run)) {
                    if m.component[g.a] == m.component[g.b] {
                        let off = base.map_or(0., |f| f.log_odds(g.x));
                        let p = logistic(off + m.strength[g.a] - m.strength[g.b]);
                        sq += (p - g.y).powi(2);
                        cnt += 1;
                    }
                }
            }
            if cnt > 0 && sq / cnt as f64 <= best.1 {
                best = (pen, sq / cnt as f64);
            }
        }
        best.0
    }
    fn predict(&self, a: usize, b: usize) -> Option<f64> {
        (self.component[a] == self.component[b])
            .then(|| logistic(self.strength[a] - self.strength[b]))
    }
}

#[derive(Serialize)]
struct Rating {
    tag: String,
    group: usize,
    size: usize,
    score: i32,
    wars: usize,
    foes: usize,
    most: usize,
    runs: usize,
    range: Option<[i32; 2]>,
}

#[derive(Serialize)]
pub struct Table {
    metric: String,
    period: String,
    single: bool,
    rows: Vec<Rating>,
    wars: usize,
    covered: usize,
    folds: usize,
    errors: Option<[f64; 3]>,
}

fn table(
    bouts: &[&Bout],
    outcome: usize,
    label: &str,
    period: &str,
    single: bool,
) -> Option<Table> {
    let valid: Vec<_> = bouts
        .iter()
        .filter_map(|b| {
            Some((
                *b,
                b.outcomes[outcome].filter(|v| v.is_finite() && (0.0..=1.).contains(v))?,
            ))
        })
        .collect();
    let tags: Vec<_> = valid
        .iter()
        .flat_map(|(b, _)| b.tags.iter().map(String::as_str))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if tags.is_empty() {
        return None;
    }
    let n = tags.len();
    let index = |s: &str| tags.binary_search(&s).unwrap();
    let games: Vec<_> = valid
        .iter()
        .map(|(b, y)| Game {
            run: b.run,
            a: index(&b.tags[0]),
            b: index(&b.tags[1]),
            y: *y,
            x: &b.selection,
        })
        .collect();
    let model = Model::fit(n, &games.iter().collect::<Vec<_>>());
    let mut ranges = vec![Vec::new(); n];
    let mut errors = [0.; 3];
    let mut covered = 0;
    let mut folds = 0;
    for held in games.iter().map(|g| g.run).collect::<BTreeSet<_>>() {
        let train: Vec<_> = games.iter().filter(|g| g.run != held).collect();
        if train.is_empty() {
            continue;
        }
        let fit = Model::fit(n, &train);
        let baseline = Fit::new(&train.iter().map(|g| (g.x, g.y)).collect::<Vec<_>>());
        let mut sum = [0.; 3];
        let mut count = 0;
        for g in games.iter().filter(|g| g.run == held) {
            let Some(p) = fit.predict(g.a, g.b) else {
                continue;
            };
            for (i, q) in [0.5, baseline.predict(g.x), p].into_iter().enumerate() {
                sum[i] += (g.y - q).powi(2)
            }
            count += 1;
        }
        if count > 0 {
            folds += 1;
            covered += count;
            for i in 0..3 {
                errors[i] += sum[i] / count as f64
            }
        }
        for id in train
            .iter()
            .flat_map(|g| [g.a, g.b])
            .collect::<BTreeSet<_>>()
        {
            ranges[id].push(elo(fit.strength[id]).round() as i32)
        }
    }
    let mut sizes = vec![0; n];
    for &c in &model.component {
        sizes[c] += 1
    }
    let mut rows: Vec<_> = tags
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut foes = std::collections::BTreeMap::new();
            let mut seen = BTreeSet::new();
            let mut wars = 0;
            for g in games.iter().filter(|g| g.a == i || g.b == i) {
                *foes.entry(if g.a == i { g.b } else { g.a }).or_insert(0) += 1;
                seen.insert(g.run);
                wars += 1;
            }
            let group = model.component[i];
            let r = &ranges[i];
            Rating {
                tag: t.to_string(),
                group,
                size: sizes[group],
                score: elo(model.strength[i]).round() as i32,
                wars,
                foes: foes.len(),
                most: foes.values().copied().max().unwrap_or(0),
                runs: seen.len(),
                range: if seen.len() > 1 && r.len() > 1 {
                    Some([*r.iter().min().unwrap(), *r.iter().max().unwrap()])
                } else {
                    None
                },
            }
        })
        .collect();
    rows.sort_by_key(|r| {
        (
            std::cmp::Reverse(r.size),
            r.group,
            std::cmp::Reverse(r.score),
        )
    });
    let errors = (folds > 0).then(|| errors.map(|e| e / folds as f64));
    if !single {
        let first = rows[0].group;
        let leaders = rows
            .iter()
            .filter(|r| r.group == first && r.runs >= 2 && r.foes >= 2)
            .take(8)
            .map(|r| format!("{} {} ({} wars)", r.tag, r.score, r.wars))
            .collect::<Vec<_>>();
        println!(
            "  {period} {label}, {} wars, largest group {} of {} nations: {}",
            games.len(),
            rows[0].size,
            n,
            leaders.join(", ")
        );
        if let Some([even, base, bt]) = errors {
            println!("    {covered}/{} held-out pairs connected, {folds} runs, MSE even {even:.5}, prewar {base:.5}, rating {bt:.5}",games.len())
        }
    }
    Some(Table {
        metric: label.into(),
        period: period.into(),
        single,
        rows,
        wars: games.len(),
        covered,
        folds,
        errors,
    })
}

/// Fit each period independently on raw shares before mirroring or blending.
pub fn report(found: &[Bout]) -> Vec<Table> {
    println!("Nation ratings from head-to-head results (Bradley-Terry, 1500 center). Leaders need two runs and two opponents. Compare within groups only.");
    let mut tables = Vec::new();
    for single in [false, true] {
        for (period, start, end) in [
            ("All", 0, i64::MAX),
            ("2275-77", 2275, 2277),
            ("2278-80", 2278, 2280),
            ("2281-84", 2281, 2284),
        ] {
            let sample: Vec<_> = found
                .iter()
                .filter(|b| (!single || b.single) && b.year >= start && b.year <= end)
                .collect();
            for (o, label) in [
                (6, "Strategic"),
                (2, "Combat"),
                (3, "Manpower efficiency"),
                (1, "Equipment efficiency"),
            ] {
                if let Some(t) = table(&sample, o, label, period, single) {
                    tables.push(t)
                }
            }
        }
    }
    tables
}

/// Forecasts fitted without either perspective of the evaluated campaign.
#[derive(Clone, Copy, Serialize)]
pub struct Forecast {
    pub pre: f64,
    pub material: Option<f64>,
    pub full: f64,
    pub parts: [f64; 4],
    pub elo: [i32; 2],
}

impl Forecast {
    pub fn reverse(self) -> Self {
        Self {
            pre: 1. - self.pre,
            material: self.material.map(|p| 1. - p),
            full: 1. - self.full,
            parts: self.parts.map(|v| -v),
            elo: [self.elo[1], self.elo[0]],
        }
    }
}

/// Material forecasts cover disconnected opponents too.
#[derive(Clone, Copy, Serialize)]
pub struct Check {
    pub pre: f64,
    pub familiar: bool,
    pub ordinary: Option<f64>,
    pub historical: Option<f64>,
}
impl Check {
    pub fn reverse(self) -> Self {
        Self {
            pre: 1. - self.pre,
            familiar: self.familiar,
            ordinary: self.ordinary.map(|p| 1. - p),
            historical: self.historical.map(|p| 1. - p),
        }
    }
}

/// Bradley-Terry comparisons at the same fixed penalty on either side of pair removal.
fn history(train: &[&Game], model: &Model, a: usize, b: usize, pre: f64) -> Check {
    let ordinary = model.predict(a, b);
    let other: Vec<_> = train
        .iter()
        .copied()
        .filter(|g| !((g.a == a && g.b == b) || (g.a == b && g.b == a)))
        .collect();
    let familiar = other.len() != train.len();
    let historical = if familiar {
        Model::fit(model.strength.len(), &other).predict(a, b)
    } else {
        ordinary
    };
    Check {
        pre,
        familiar,
        ordinary,
        historical,
    }
}

/// Rich training observation with dyadic pair, army focus, infantry line, and reliability weight.
struct RichGame<'a> {
    run: usize,
    a: usize,
    b: usize,
    pair: usize,
    pair_sign: f64,
    army: [usize; 2],
    line: [usize; 2],
    y: f64,
    w: f64,
    x: &'a [f64],
}

/// Group-regularized joint logistic fit with nation, dyadic matchup, and army/line effects.
struct RichJoint {
    beta: Vec<f64>,
    strength: Vec<f64>,
    pair_strength: Vec<f64>,
    army_strength: Vec<f64>,
    line_strength: Vec<f64>,
}

impl RichJoint {
    #[allow(clippy::too_many_arguments)]
    fn fit_with(
        n_tags: usize,
        n_pairs: usize,
        n_armies: usize,
        n_lines: usize,
        train: &[&RichGame],
        width: usize,
        use_groups: bool,
        c_x: f64,
        lam_tag: f64,
        lam_pair: f64,
        lam_group: f64,
    ) -> Self {
        let total_w = train.iter().map(|g| g.w).sum::<f64>().max(1e-8);
        let scale: Vec<f64> = (0..width)
            .map(|j| {
                let rms =
                    (train.iter().map(|g| g.w * g.x[j].powi(2)).sum::<f64>() / total_w).sqrt();
                if rms > 1e-8 {
                    rms
                } else {
                    1.
                }
            })
            .collect();
        let extra_groups = if use_groups { n_armies + n_lines } else { 0 };
        let use_pairs = lam_pair < 1e5;
        let pair_cols = if use_pairs { n_pairs } else { 0 };
        let total_cols = width + n_tags + pair_cols + extra_groups;
        let mut columns: Vec<Vec<(usize, f64)>> = vec![Vec::new(); total_cols];
        for (i, g) in train.iter().enumerate() {
            for j in 0..width {
                if g.x[j] != 0. {
                    columns[j].push((i, g.x[j] / scale[j]));
                }
            }
            columns[width + g.a].push((i, 1.));
            columns[width + g.b].push((i, -1.));
            if use_pairs {
                columns[width + n_tags + g.pair].push((i, g.pair_sign));
            }
            if use_groups && g.army[0] != g.army[1] {
                let off = width + n_tags + pair_cols;
                columns[off + g.army[0]].push((i, 1.));
                columns[off + g.army[1]].push((i, -1.));
            }
            if use_groups && g.line[0] != g.line[1] {
                let off = width + n_tags + pair_cols + n_armies;
                columns[off + g.line[0]].push((i, 1.));
                columns[off + g.line[1]].push((i, -1.));
            }
        }
        let pen_x = (c_x * total_w).max(1e-4);
        let mut weights = vec![0.; total_cols];
        let mut logits = vec![0.; train.len()];
        let bounds: Vec<f64> = columns
            .iter()
            .enumerate()
            .map(|(j, col)| {
                let pen = if j < width {
                    pen_x
                } else if j < width + n_tags {
                    lam_tag
                } else if j < width + n_tags + pair_cols {
                    lam_pair
                } else {
                    lam_group
                };
                pen + 0.25 * col.iter().map(|&(i, x)| train[i].w * x * x).sum::<f64>()
            })
            .collect();
        for _ in 0..220 {
            let mut largest = 0f64;
            for (j, col) in columns.iter().enumerate() {
                if col.is_empty() {
                    continue;
                }
                let pen = if j < width {
                    pen_x
                } else if j < width + n_tags {
                    lam_tag
                } else if j < width + n_tags + pair_cols {
                    lam_pair
                } else {
                    lam_group
                };
                let mut gradient = pen * weights[j];
                for &(i, x) in col {
                    gradient += train[i].w * x * (logistic(logits[i]) - train[i].y);
                }
                let step = gradient / bounds[j];
                largest = largest.max(step.abs());
                weights[j] -= step;
                if step.abs() > 1e-15 {
                    for &(i, x) in col {
                        logits[i] -= step * x;
                    }
                }
            }
            if largest < 1e-7 {
                break;
            }
        }
        let mut cursor = width;
        let beta: Vec<f64> = weights[..width]
            .iter()
            .zip(&scale)
            .map(|(w, s)| w / s)
            .collect();
        let strength = weights[cursor..cursor + n_tags].to_vec();
        cursor += n_tags;
        let pair_strength = if use_pairs {
            let v = weights[cursor..cursor + n_pairs].to_vec();
            cursor += n_pairs;
            v
        } else {
            vec![0.; n_pairs]
        };
        let (army_strength, line_strength) = if use_groups {
            let a_v = weights[cursor..cursor + n_armies].to_vec();
            let l_v = weights[cursor + n_armies..cursor + n_armies + n_lines].to_vec();
            (a_v, l_v)
        } else {
            (vec![0.; n_armies], vec![0.; n_lines])
        };
        Self {
            beta,
            strength,
            pair_strength,
            army_strength,
            line_strength,
        }
    }

    fn fit_tuned(
        n_tags: usize,
        n_pairs: usize,
        n_armies: usize,
        n_lines: usize,
        train: &[&RichGame],
        width: usize,
        use_groups: bool,
    ) -> Self {
        let runs: Vec<usize> = train
            .iter()
            .map(|g| g.run)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let grid = [
            (0.02, 1.3, 0.85, 5.0),
            (0.04, 1.7, 0.75, 6.0),
            (0.08, 2.2, 1.15, 8.0),
            (0.03, 1.5, 1e6, 6.0),
        ];
        let best_cfg = if runs.len() >= 2 {
            let big: Vec<usize> = runs
                .iter()
                .copied()
                .filter(|&r| train.iter().filter(|g| g.run == r).count() >= 10)
                .collect();
            let folds = if big.len() >= 2 { &big } else { &runs };
            let mut best = (grid[0], f64::INFINITY);
            for cfg in grid {
                let mut sq = 0.;
                let mut cnt = 0usize;
                for held in crate::overperformance::groups(folds) {
                    let sub: Vec<&RichGame> = train
                        .iter()
                        .copied()
                        .filter(|g| !held.contains(&g.run))
                        .collect();
                    if sub.is_empty() {
                        continue;
                    }
                    let m = Self::fit_with(
                        n_tags, n_pairs, n_armies, n_lines, &sub, width, use_groups, cfg.0, cfg.1,
                        cfg.2, cfg.3,
                    );
                    for g in train.iter().filter(|g| held.contains(&g.run)) {
                        let p = logistic(m.parts(g).iter().sum());
                        sq += (p - g.y).powi(2);
                        cnt += 1;
                    }
                }
                if cnt > 0 && (sq / cnt as f64) < best.1 {
                    best = (cfg, sq / cnt as f64);
                }
            }
            best.0
        } else {
            (0.025, 1.4, 0.9, 5.0)
        };
        Self::fit_with(
            n_tags, n_pairs, n_armies, n_lines, train, width, use_groups, best_cfg.0, best_cfg.1,
            best_cfg.2, best_cfg.3,
        )
    }

    fn parts(&self, g: &RichGame) -> [f64; 4] {
        use crate::overperformance::{C, COMBINED, C_MAT, S};
        let mat_end = S + C_MAT;
        let arm_end = mat_end + COMBINED.len() + (C - C_MAT);
        let mut p = [
            0.,
            (self.army_strength[g.army[0]] - self.army_strength[g.army[1]])
                + (self.line_strength[g.line[0]] - self.line_strength[g.line[1]]),
            0.,
            (self.strength[g.a] - self.strength[g.b]) + g.pair_sign * self.pair_strength[g.pair],
        ];
        for (j, (w, v)) in self.beta.iter().zip(g.x).enumerate() {
            let group = if j < mat_end {
                0
            } else if j < arm_end {
                1
            } else {
                2
            };
            p[group] += w * v;
        }
        p
    }
}

/// Campaign-held-out forecasts using the same eligible wars for each candidate.
pub fn forecasts(
    bouts: &[Bout],
    runs: &[usize],
    with_material: bool,
) -> (
    Vec<[Option<Forecast>; crate::overperformance::K]>,
    Vec<[Option<Check>; crate::overperformance::K]>,
) {
    use crate::overperformance::{
        bout_weight, full_row, precision_weights, C, COMBINED, C_MAT, K, S,
    };
    let tags: Vec<_> = bouts
        .iter()
        .flat_map(|b| b.tags.iter().map(String::as_str))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let armies: Vec<_> = bouts
        .iter()
        .flat_map(|b| b.armies.iter().map(String::as_str))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let lines: Vec<_> = bouts
        .iter()
        .flat_map(|b| b.lines.iter().map(String::as_str))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let index = |s: &str| tags.binary_search(&s).unwrap();
    let army_idx = |s: &str| armies.binary_search(&s).unwrap();
    let line_idx = |s: &str| lines.binary_search(&s).unwrap();
    let pairs: Vec<(usize, usize)> = bouts
        .iter()
        .map(|b| {
            let (u, v) = (index(&b.tags[0]), index(&b.tags[1]));
            (u.min(v), u.max(v))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let pair_idx = |u: usize, v: usize| {
        let key = (u.min(v), u.max(v));
        let idx = pairs.binary_search(&key).unwrap();
        let sign = if u < v {
            1.
        } else if u > v {
            -1.
        } else {
            0.
        };
        (idx, sign)
    };
    let mat_len = S + C_MAT;
    let full_len = mat_len + COMBINED.len() + (C - C_MAT) + 6;
    let features: Vec<Vec<f64>> = bouts.iter().map(full_row).collect();
    let mut rows = vec![[None; K]; bouts.len()];
    let mut checks = vec![[None; K]; bouts.len()];
    use rayon::prelude::*;
    let jobs: Vec<(usize, usize)> = (0..K)
        .flat_map(|o| runs.iter().map(move |&held| (o, held)))
        .collect();
    let noises: Vec<(usize, [Option<crate::overperformance::Noise>; K])> = runs
        .par_iter()
        .map(|&held| {
            let tr: Vec<&Bout> = bouts.iter().filter(|b| b.run != held).collect();
            (held, precision_weights(&tr))
        })
        .collect();
    let found: Vec<(usize, Vec<(usize, Check, Option<Forecast>)>)> = jobs
        .par_iter()
        .map(|&(o, held)| {
            (o, {
                let tr_bouts: Vec<&Bout> = bouts.iter().filter(|b| b.run != held).collect();
                if tr_bouts.is_empty() {
                    return (o, Vec::new());
                }
                let noise = noises.iter().find(|n| n.0 == held).and_then(|n| n.1[o]);
                let train_runs: Vec<usize> = runs.iter().copied().filter(|&r| r != held).collect();
                let valid_games: Vec<Game> = bouts
                    .iter()
                    .zip(&features)
                    .filter(|(b, _)| b.run != held)
                    .filter_map(|(b, x)| {
                        Some(Game {
                            run: b.run,
                            a: index(&b.tags[0]),
                            b: index(&b.tags[1]),
                            y: b.outcomes[o].filter(|y| (0.0..=1.).contains(y))?,
                            x: &x[..mat_len],
                        })
                    })
                    .collect();
                if valid_games.is_empty() {
                    return (o, Vec::new());
                }
                let rich_games: Vec<RichGame> = bouts
                    .iter()
                    .zip(&features)
                    .filter(|(b, _)| b.run != held)
                    .filter_map(|(b, x)| {
                        let (a, z) = (index(&b.tags[0]), index(&b.tags[1]));
                        let (pair, pair_sign) = pair_idx(a, z);
                        Some(RichGame {
                            run: b.run,
                            a,
                            b: z,
                            pair,
                            pair_sign,
                            army: [army_idx(&b.armies[0]), army_idx(&b.armies[1])],
                            line: [line_idx(&b.lines[0]), line_idx(&b.lines[1])],
                            y: b.outcomes[o].filter(|y| (0.0..=1.).contains(y))?,
                            w: bout_weight(b, o, noise),
                            x,
                        })
                    })
                    .collect();
                let train_bt: Vec<&Game> = valid_games.iter().collect();
                let train_rich: Vec<&RichGame> = rich_games.iter().collect();
                let pre_rows: Vec<(usize, Vec<f64>, f64, f64)> = rich_games
                    .iter()
                    .map(|g| (g.run, g.x[..mat_len].to_vec(), g.y, g.w))
                    .collect();
                let pre = Fit::tuned(&pre_rows, &train_runs);
                let ordinary = Model::fit(tags.len(), &train_bt);
                let bt_pen = Model::tuned_penalty(tags.len(), &train_bt, None);
                let bt = Model::offset_penalized(tags.len(), &train_bt, None, bt_pen);
                let material = with_material.then(|| {
                    RichJoint::fit_tuned(
                        tags.len(),
                        pairs.len(),
                        armies.len(),
                        lines.len(),
                        &train_rich,
                        mat_len,
                        false,
                    )
                });
                let full = RichJoint::fit_tuned(
                    tags.len(),
                    pairs.len(),
                    armies.len(),
                    lines.len(),
                    &train_rich,
                    full_len,
                    true,
                );
                let mut out = Vec::new();
                for (i, (b, x)) in bouts.iter().zip(&features).enumerate() {
                    if b.run != held || b.outcomes[o].is_none() {
                        continue;
                    }
                    let (a, z) = (index(&b.tags[0]), index(&b.tags[1]));
                    let pre_p = pre.predict(&x[..mat_len]);
                    let check = history(&train_bt, &ordinary, a, z, pre_p);
                    if bt.predict(a, z).is_none() {
                        out.push((i, check, None));
                        continue;
                    };
                    let (pair, pair_sign) = pair_idx(a, z);
                    let eval_game = RichGame {
                        run: b.run,
                        a,
                        b: z,
                        pair,
                        pair_sign,
                        army: [army_idx(&b.armies[0]), army_idx(&b.armies[1])],
                        line: [line_idx(&b.lines[0]), line_idx(&b.lines[1])],
                        y: 0.5,
                        w: 1.,
                        x,
                    };
                    let parts = full.parts(&eval_game);
                    let mat_eval = RichGame {
                        x: &x[..mat_len],
                        ..eval_game
                    };
                    let forecast = Forecast {
                        material: material
                            .as_ref()
                            .map(|m| logistic(m.parts(&mat_eval).iter().sum())),
                        full: logistic(parts.iter().sum()),
                        parts,
                        pre: pre_p,
                        elo: [a, z].map(|i| elo(bt.strength[i]).round() as i32),
                    };
                    out.push((i, check, Some(forecast)));
                }
                out
            })
        })
        .collect();
    for (o, list) in found {
        for (i, check, forecast) in list {
            checks[i][o] = Some(check);
            rows[i][o] = forecast;
        }
    }
    (rows, checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn game(a: usize, b: usize, y: f64) -> Game<'static> {
        Game {
            run: 0,
            a,
            b,
            y,
            x: &[],
        }
    }
    #[test]
    fn historical_strength_excludes_both_orders_and_reports_disconnection() {
        let games = [
            game(0, 1, 1.),
            game(1, 0, 0.),
            game(0, 2, 1.),
            game(1, 2, 1.),
        ];
        let train: Vec<_> = games.iter().collect();
        let check = history(&train, &Model::fit(3, &train), 0, 1, 0.3);
        assert!(check.familiar && check.ordinary.unwrap() > 0.5);
        assert_eq!(check.historical, Some(0.5));
        assert_eq!(check.reverse().historical, Some(0.5));
        let train = &train[..3];
        let model = Model::fit(3, train);
        assert!(history(train, &model, 0, 1, 0.3).historical.is_none());
        let new = history(train, &model, 1, 2, 0.3);
        assert!(!new.familiar);
        assert_eq!(new.ordinary, new.historical);
    }

    #[test]
    fn joint_learns_nation_and_material_effects_together() {
        let rich = |a, b, x: &'static [f64], y| RichGame {
            run: 0,
            a,
            b,
            pair: 0,
            pair_sign: 0.,
            army: [0, 0],
            line: [0, 0],
            y,
            w: 1.,
            x,
        };
        let a = rich(0, 1, &[1., 0.], 0.95);
        let b = rich(0, 1, &[-1., 0.], 0.45);
        let m = RichJoint::fit_with(2, 1, 1, 1, &[&a, &b], 2, false, 0.02, 1., 1e6, 1.);
        assert!(m.beta[0] > 0. && m.strength[0] > m.strength[1]);
        assert_eq!(m.beta[1], 0.);
        let x = m.parts(&a);
        let y = m.parts(&rich(1, 0, &[-1., 0.], 0.05));
        assert!((x.iter().sum::<f64>() + y.iter().sum::<f64>()).abs() < 1e-9);
    }
    #[test]
    fn disconnected_and_unseen_opponents_are_unscored() {
        let m = Model::fit(5, &[&game(0, 1, 1.), &game(2, 3, 0.)]);
        assert!(m.predict(0, 2).is_none() && m.predict(0, 4).is_none());
        assert!(m.predict(0, 1).unwrap() > 0.5);
    }
    #[test]
    fn chains_and_reversal() {
        let m = Model::fit(3, &[&game(0, 1, 0.9), &game(1, 2, 0.9)]);
        let r = Model::fit(3, &[&game(2, 1, 0.1), &game(1, 0, 0.1)]);
        assert!(m.predict(0, 2).unwrap() > m.predict(0, 1).unwrap());
        assert!((m.predict(0, 2).unwrap() + r.predict(2, 0).unwrap() - 1.).abs() < 1e-8);
        assert!((elo(0.) - 1500.).abs() < 1e-9);
    }
}
