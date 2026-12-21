//! Postwar diagnostics kept separate from prewar predictors.

use crate::save::Save;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Board {
    units: BTreeMap<String, BTreeMap<String, String>>,
    world: BTreeSet<String>,
    states: BTreeMap<String, BTreeSet<u32>>,
    split: BTreeSet<String>,
}

impl Board {
    pub fn read(save: &Save) -> Self {
        let mut b = Self::default();
        let mut origins = BTreeMap::<String, Vec<String>>::new();
        for n in save.nations.values() {
            let ids = &n.readiness.identities;
            b.world.extend(ids.keys().cloned());
            if ids.len() == n.size() {
                b.units.insert(n.tag.clone(), ids.clone());
            }
            b.states
                .insert(n.tag.clone(), n.economy.assets.controlled.clone());
            if n.economy.assets.states > 0. {
                origins
                    .entry(n.original_tag.clone().unwrap_or_else(|| n.tag.clone()))
                    .or_default()
                    .push(n.tag.clone());
            }
        }
        for (parent, tags) in origins {
            if tags.len() > 1 {
                b.split.extend(tags);
                b.split.insert(parent);
            }
        }
        b
    }

    /// Reconcile changes in deployed units and state control across two saves.
    pub fn transition(&self, end: &Self, tag: &str) -> Option<String> {
        let start = self.units.get(tag)?;
        let finish = end.units.get(tag)?;
        let before = self.states.get(tag)?;
        let after = end.states.get(tag)?;
        let gone = start.keys().filter(|id| !end.world.contains(*id)).count();
        let sent = start
            .keys()
            .filter(|id| !finish.contains_key(*id) && end.world.contains(*id))
            .count();
        let added = finish.keys().filter(|id| !self.world.contains(*id)).count();
        let received = finish
            .keys()
            .filter(|id| !start.contains_key(*id) && self.world.contains(*id))
            .count();
        let changed = start
            .iter()
            .filter(|(id, t)| finish.get(*id).is_some_and(|new| new != *t))
            .count();
        Some(format!("divisions {} -> {} | new IDs {added}, missing {gone}, transfers in {received} out {sent}, template switches {changed} | state control +{} -{}",start.len(),finish.len(),after.difference(before).count(),before.difference(after).count()))
    }

    /// Original divisions still present, IDs missing worldwide and share of initial states retained.
    pub fn retained(&self, end: &Self, tag: &str) -> Option<[f64; 3]> {
        if self.split.contains(tag) || end.split.contains(tag) {
            return None;
        }
        let [gone, lost] = self.loss(end, tag)?;
        let start = self.units.get(tag)?;
        let finish = end.units.get(tag)?;
        let kept = start.keys().filter(|id| finish.contains_key(*id)).count();
        Some([
            kept as f64,
            (gone * start.len() as f64).round(),
            100. * (1. - lost),
        ])
    }

    fn loss(&self, end: &Self, t: &str) -> Option<[f64; 2]> {
        let ids = self.units.get(t)?;
        end.units.get(t)?;
        let states = self.states.get(t)?;
        let after = end.states.get(t)?;
        if ids.is_empty() || states.is_empty() {
            return None;
        }
        let missing = ids.keys().filter(|id| !end.world.contains(*id)).count();
        Some([
            missing as f64 / ids.len() as f64,
            states.difference(after).count() as f64 / states.len() as f64,
        ])
    }

    /// Half of one plus the second nation's share of its states lost minus the first's, or None
    /// across a split.
    pub fn kept(&self, end: &Self, a: &str, b: &str) -> Option<f64> {
        let split = [a, b]
            .iter()
            .any(|t| self.split.contains(*t) || end.split.contains(*t));
        if split {
            return None;
        }
        Some((1. + self.loss(end, b)?[1] - self.loss(end, a)?[1]) / 2.)
    }

    pub fn compare(&self, end: &Self, a: &str, b: &str, residual: f64, clean: bool) -> Option<Row> {
        let x = self.loss(end, a)?;
        let y = self.loss(end, b)?;
        let split = [a, b]
            .iter()
            .any(|t| self.split.contains(*t) || end.split.contains(*t));
        Some(Row {
            residual,
            gone: y[0] - x[0],
            land: y[1] - x[1],
            clean: clean && !split,
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Row {
    residual: f64,
    gone: f64,
    land: f64,
    clean: bool,
}

fn correlation(rows: &[&Row], x: fn(&Row) -> f64, y: fn(&Row) -> f64) -> String {
    let n = rows.len() as f64;
    let mx = rows.iter().map(|r| x(r)).sum::<f64>() / n;
    let my = rows.iter().map(|r| y(r)).sum::<f64>() / n;
    let (mut xy, mut xx, mut yy) = (0., 0., 0.);
    for r in rows {
        let (u, v) = (x(r) - mx, y(r) - my);
        xy += u * v;
        xx += u * u;
        yy += v * v;
    }
    if xx * yy <= 1e-18 {
        return "n/a".into();
    }
    format!("{:.3}", xy / (xx * yy).sqrt())
}

pub fn report(rows: &[Row]) {
    for clean in [false, true] {
        let sample: Vec<_> = rows.iter().filter(|r| !clean || r.clean).collect();
        if sample.len() < 3 {
            continue;
        }
        let label = if clean {
            "recent single, no split"
        } else {
            "all"
        };
        println!("  Operational residual {label} n={} | r missing {} | r lost control {} | r missing vs control {}",sample.len(),correlation(&sample,|r|r.residual,|r|r.gone),correlation(&sample,|r|r.residual,|r|r.land),correlation(&sample,|r|r.gone,|r|r.land));
        for high in [false, true] {
            let group: Vec<_> = sample
                .iter()
                .filter(|r| (r.gone.abs() >= 0.20) == high)
                .collect();
            if group.is_empty() {
                continue;
            }
            let mean = |f: fn(&Row) -> f64| {
                100. * group.iter().map(|r| f(r)).sum::<f64>() / group.len() as f64
            };
            println!("    missing gap {}20pp n={} | MAE {:.2}pp | residual toward side with fewer missing {:.2}pp | control loss gap {:.2}pp",if high{">="}else{"<"},group.len(),mean(|r|r.residual.abs()),mean(|r|if r.gone==0.{0.}else{r.gone.signum()*r.residual}),mean(|r|r.land.abs()));
        }
    }
}

/// Two consecutive monthly intervals of an observed single-opponent war.
pub fn lag(start: &Board, mid: &Board, end: &Board, a: &str, b: &str) -> Option<Row> {
    if [start, mid, end]
        .iter()
        .any(|s| s.split.contains(a) || s.split.contains(b))
    {
        return None;
    }
    let x = start.loss(mid, a)?;
    let y = start.loss(mid, b)?;
    let l = mid.loss(end, a)?;
    let r = mid.loss(end, b)?;
    Some(Row {
        gone: y[0] - x[0],
        land: r[1] - l[1],
        residual: y[1] - x[1],
        clean: true,
    })
}

pub fn lag_report(label: &str, rows: &[Row]) {
    let group: Vec<_> = rows.iter().collect();
    if group.len() >= 3 {
        println!("  Monthly sequence {label} n={} ({} unequal) | r missing vs later control loss {} | r earlier vs later control loss {}",group.len(),group.iter().filter(|r|r.gone!=0.).count(),correlation(&group,|r|r.gone,|r|r.land),correlation(&group,|r|r.residual,|r|r.land));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conversion_and_transfer_are_not_missing() {
        let mut start = Board::default();
        let mut end = Board::default();
        start.units.insert(
            "NCR".into(),
            [
                ("1".into(), "a".into()),
                ("2".into(), "a".into()),
                ("3".into(), "b".into()),
            ]
            .into(),
        );
        end.units
            .insert("NCR".into(), [("1".into(), "b".into())].into());
        end.world = ["1".into(), "2".into()].into();
        start.states.insert("NCR".into(), [1, 2].into());
        end.states.insert("NCR".into(), [2, 3].into());
        start.world = start.units["NCR"].keys().cloned().collect();
        let line = start.transition(&end, "NCR").unwrap();
        assert!(line.contains("missing 1, transfers in 0 out 1, template switches 1"));
        assert_eq!(start.loss(&end, "NCR"), Some([1. / 3., 0.5]));
    }
}
