//! Bilateral war observations for one tracked nation in one run.

use crate::save::{Save, SavedNation};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct Relation {
    pub air_scores: [Option<f64>; 2],
    pub start: String,
    pub lost: Option<u64>,
    pub inflicted: Option<u64>,
    /// The war score the game gives for equipment destroyed, dealt then taken.
    pub equipment_damage: Option<(f64, f64)>,
    /// Provinces captured from the enemy, then by the enemy.
    pub captured: Option<(usize, usize)>,
}

/// HOI dates use a fixed February and can include hour 24.
pub(crate) fn day(date: &str) -> Option<i64> {
    let mut parts = date.split('.');
    let year = parts.next()?.parse::<i64>().ok()?;
    let month = parts.next()?.parse::<usize>().ok()?;
    let d = parts.next()?.parse::<i64>().ok()?;
    let lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&month) || !(1..=lengths[month - 1]).contains(&d) {
        return None;
    }
    Some(year * 365 + lengths[..month - 1].iter().sum::<i64>() + d - 1)
}

#[derive(Clone, Copy)]
pub(crate) struct Force {
    pub(crate) men: f64,
    pub(crate) mils: f64,
}
impl Force {
    pub(crate) fn read(n: &SavedNation) -> Self {
        Self {
            men: n.readiness.men,
            mils: n.economy.active_mils,
        }
    }
}

/// Equal weight on relative fielded manpower and active military industry.
pub(crate) fn score(own: Force, enemy: Force) -> Option<f64> {
    let inputs = [own.men, own.mils, enemy.men, enemy.mils];
    inputs
        .iter()
        .all(|v| v.is_finite() && *v > 0.)
        .then(|| 100. * ((enemy.men / own.men) * (enemy.mils / own.mils)).sqrt())
}

#[derive(Default)]
pub struct History {
    snapshots: BTreeMap<i64, BTreeMap<String, Force>>,
    active: BTreeMap<String, Relation>,
}

fn losses(r: &Relation) -> String {
    let (Some(a), Some(b)) = (r.inflicted, r.lost) else {
        return "casualties unavailable".into();
    };
    let rate = if b == 0 {
        "n/a".to_string()
    } else {
        format!("{:.2}", a as f64 / b as f64)
    };
    format!("inflicted {a}, lost {b}, exchange {rate}")
}

/// Keep a surrender separate from credit for causing it.
fn event(save: &Save, tag: &str, start: i64, now: i64, closed: bool) -> Option<String> {
    let n = save.nations.get(tag)?;
    for (kind, date) in [
        ("capitulation", &n.capitulation_date),
        ("surrender", &n.last_surrender),
    ] {
        if let Some(d) = date
            .as_deref()
            .and_then(day)
            .filter(|d| *d >= start && *d <= now)
        {
            let note = if closed {
                " (interval only, attribution unknown)"
            } else {
                " (country-wide)"
            };
            return Some(format!("{tag} {kind} day {}{note}", d - start));
        }
    }
    None
}

impl History {
    /// Observe every checkpoint, including dates outside the requested output year.
    pub fn observe(&mut self, save: &Save, tag: &str, run: usize, show: bool) {
        let Some(now) = day(&save.date) else { return };
        let Some(n) = save.nations.get(tag) else {
            return;
        };
        if show {
            for (enemy, old) in &self.active {
                if n.relations.get(enemy).is_some_and(|r| r.start == old.start) {
                    continue;
                }
                let Some(start) = day(&old.start) else {
                    continue;
                };
                let previous = self
                    .snapshots
                    .last_key_value()
                    .map(|(d, _)| *d)
                    .unwrap_or(now);
                println!("  {} run {run} {tag} vs {enemy} | relation gone by day {} (last seen day {}) | last observed {}",save.date,now-start,previous-start,losses(old));
                for t in [tag, enemy.as_str()] {
                    if let Some(e) = event(save, t, start, now, true) {
                        println!("    {e}");
                    }
                }
            }
            for (enemy, r) in &n.relations {
                let Some(start) = day(&r.start).filter(|s| *s <= now) else {
                    continue;
                };
                let pre = self.snapshots.range(..start).next_back();
                let rating = pre.and_then(|(when,forces)|{
                    let own=*forces.get(tag)?;
                    let foe=*forces.get(enemy)?;
                    let strength=score(Force{men:10000.,mils:50.},foe)?;
                    let relative=score(own,foe).map(|v|format!("{v:.1}")).unwrap_or_else(||"n/a".into());
                    let age=start-when;
                    let manpower=format!("{:.0}/{:.0}",foe.men,own.men);
                    let industry=format!("{:.0}/{:.0}",foe.mils,own.mils);
                    Some(format!("{strength:.1}, relative {relative} ({age}d prewar, enemy/self MP {manpower}, active mils {industry})"))
                }).unwrap_or_else(||"unavailable".into());
                let elapsed = now - start;
                let date = &save.date;
                let began = &r.start;
                let counters = losses(r);
                println!("  {date} run {run} {tag} vs {enemy} | start {began} | observed day {elapsed} | opponent {rating} | {counters}");
                for t in [tag, enemy.as_str()] {
                    if let Some(e) = event(save, t, start, now, false) {
                        println!("    {e}");
                    }
                }
            }
        }
        self.active = n.relations.clone();
        self.snapshots.insert(
            now,
            save.nations
                .values()
                .map(|m| (m.tag.clone(), Force::read(m)))
                .collect(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parity_and_scale() {
        let a = Force {
            men: 500.,
            mils: 20.,
        };
        assert_eq!(score(a, a), Some(100.));
        assert_eq!(
            score(
                a,
                Force {
                    men: 2000.,
                    mils: 20.
                }
            ),
            Some(200.)
        );
        assert_eq!(score(a, Force { men: 0., mils: 1. }), None);
    }
    #[test]
    fn elapsed_days() {
        assert_eq!(
            day("2280.3.1.1").unwrap() - day("2279.12.31.24").unwrap(),
            60
        );
        assert_eq!(day("2280.2.29"), None);
    }
    #[test]
    fn no_infinite_exchange() {
        let r = Relation {
            start: String::new(),
            inflicted: Some(10),
            lost: Some(0),
            ..Default::default()
        };
        assert!(losses(&r).ends_with("n/a"));
    }
}
