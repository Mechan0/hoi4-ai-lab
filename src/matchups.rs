//! Controlled template matchups and prewar casualty estimates.
use crate::battle::{self, Dice, Rules, Setup, Terrain};
use crate::cost::Costs;
use crate::field::Model;
use crate::pdx::{Failure, Result};
use crate::save::Save;
use crate::stats::DivisionStats as Unit;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy)]
enum Mode {
    Width,
    Roster,
    Industry,
    Manpower,
}

#[derive(Default)]
struct Trial {
    mp: [f64; 2],
    ic: [f64; 2],
    wins: [usize; 2],
}

#[derive(Clone, Copy, Default)]
pub struct SimDetail {
    pub mp_width: f64,
    pub mp_roster: f64,
    pub ic_width: f64,
    pub ic_roster: f64,
    pub win_roster: f64,
}

pub struct Simulator {
    terrain: Terrain,
    rules: Rules,
    runs: usize,
}

fn price(u: &Unit, mode: Mode) -> f64 {
    match mode {
        Mode::Industry => u.ic,
        Mode::Manpower => u.men,
        _ => u.width,
    }
}

/// Sample deployed divisions in proportion to their frequency.
fn sample<'a>(
    pool: &[&'a Unit],
    mode: Mode,
    width: f64,
    budget: f64,
    dice: &mut Dice,
) -> Vec<&'a Unit> {
    let mut out: Vec<&Unit> = Vec::new();
    let mut front = 0.;
    let mut spent = 0.;
    let mut remaining = matches!(mode, Mode::Roster).then(|| pool.to_vec());
    while front < width {
        let u = if let Some(bag) = remaining.as_mut() {
            if bag.is_empty() {
                break;
            }
            bag.swap_remove(dice.below(bag.len()))
        } else {
            pool[dice.below(pool.len())]
        };
        spent += price(u, mode);
        if spent > budget {
            break;
        }
        front += u.width;
        out.push(u);
    }
    out
}

impl Simulator {
    pub fn new(terrain: &str, runs: usize) -> Result<Self> {
        if runs == 0 {
            return Err(Failure("runs must be positive".into()));
        }
        Ok(Self {
            terrain: battle::terrain_named(terrain).map_err(Failure)?,
            rules: Rules::read(),
            runs,
        })
    }

    fn trial(&self, a: &[&Unit], b: &[&Unit], mode: Mode) -> Option<Trial> {
        self.trial_on(a, b, mode, &self.terrain)
    }

    fn trial_on(&self, a: &[&Unit], b: &[&Unit], mode: Mode, env: &Terrain) -> Option<Trial> {
        let width = env.width;
        if a.is_empty()
            || b.is_empty()
            || width <= 0.
            || a.iter().chain(b).any(|u| u.width <= 0. || u.width > width)
        {
            return None;
        }
        let budget = if matches!(mode, Mode::Industry | Mode::Manpower) {
            let full = |pool: &[&Unit]| {
                width * pool.iter().map(|u| price(u, mode)).sum::<f64>()
                    / pool.iter().map(|u| u.width).sum::<f64>()
            };
            let biggest = a.iter().chain(b).map(|u| price(u, mode)).fold(0., f64::max);
            if a.iter().chain(b).any(|u| price(u, mode) <= 0.) {
                return None;
            }
            full(a).min(full(b)).max(biggest)
        } else {
            f64::INFINITY
        };
        let mut result = Trial::default();
        let stream = |pool: &[&Unit]| {
            Dice::new(pool[0].name.bytes().fold(0x5eed_u64, |seed, b| {
                seed.wrapping_mul(257).wrapping_add(b as u64)
            }))
        };
        let mut left = stream(a);
        let mut right = stream(b);
        for i in 0..self.runs {
            let mut setup = Setup {
                attackers: sample(a, mode, width, budget, &mut left),
                defenders: sample(b, mode, width, budget, &mut right),
                terrain: env.clone(),
                directions: 1,
            };
            for side in 0..2 {
                let mut dice = Dice::new(0xabcd1234 + i as u64);
                let o = battle::fight_with(&setup, &mut dice, &self.rules, 72);
                result.wins[side] += usize::from(o.attacker_won);
                result.mp[side] += o.attacker_mp;
                result.mp[1 - side] += o.defender_mp;
                result.ic[side] += o.attacker_ic;
                result.ic[1 - side] += o.defender_ic;
                std::mem::swap(&mut setup.attackers, &mut setup.defenders);
            }
        }
        for v in result.mp.iter_mut().chain(&mut result.ic) {
            *v /= 2. * self.runs as f64;
        }
        Some(result)
    }

    /// Manpower shares, equipment IC damage shares, and symmetric battle win share on given terrain.
    pub fn detail_on(
        &self,
        a: &[Unit],
        b: &[Unit],
        terrain: Option<&Terrain>,
    ) -> Option<SimDetail> {
        let env = terrain.unwrap_or(&self.terrain);
        let left: Vec<_> = a.iter().collect();
        let right: Vec<_> = b.iter().collect();
        let tw = self.trial_on(&left, &right, Mode::Width, env)?;
        let tr = self.trial_on(&left, &right, Mode::Roster, env)?;
        let ratio = |pair: [f64; 2]| {
            let tot = pair[0] + pair[1];
            (tot > 0.).then_some(pair[1] / tot)
        };
        let denom = (2 * self.runs).max(1) as f64;
        let win_roster = (tr.wins[0] as f64 + self.runs as f64 - tr.wins[1] as f64) / denom;
        Some(SimDetail {
            mp_width: ratio(tw.mp)?,
            mp_roster: ratio(tr.mp)?,
            ic_width: ratio(tw.ic).unwrap_or(0.5),
            ic_roster: ratio(tr.ic).unwrap_or(0.5),
            win_roster,
        })
    }

    fn line(&self, label: &str, a: &[&Unit], b: &[&Unit], mode: Mode) {
        if let Some(t) = self.trial(a, b, mode) {
            let ratio = if t.mp[0] > 0. {
                format!("{:.3}", t.mp[1] / t.mp[0])
            } else {
                "n/a".into()
            };
            println!(
                "{label} | {:.2} {:.2} | {:.1} {:.1} | {:.1}% {:.1}% | {ratio}",
                t.mp[0],
                t.mp[1],
                t.ic[0],
                t.ic[1],
                100. * t.wins[0] as f64 / self.runs as f64,
                100. * t.wins[1] as f64 / self.runs as f64
            );
        } else {
            println!("{label} | unavailable");
        }
    }
}

fn groups(units: &[Unit]) -> BTreeMap<&str, Vec<&Unit>> {
    let mut grouped = BTreeMap::<&str, Vec<&Unit>>::new();
    for unit in units {
        grouped.entry(&unit.name).or_default().push(unit);
    }
    grouped
}

/// Template pairs and army-wide scenarios at one checkpoint.
pub fn matrix(file: &Path, left: &str, right: &str, terrain: &str, runs: usize) -> Result<()> {
    let sim = Simulator::new(terrain, runs)?;
    let model = Model::load()?;
    let save = Save::read(file, Some(&Costs::get().archetypes()))?;
    let load = |tag: &str| {
        save.nations
            .get(tag)
            .and_then(|n| model.roster(n))
            .ok_or_else(|| Failure(format!("No usable roster for {tag}")))
    };
    let a = load(left)?;
    let b = load(right)?;
    println!(
        "{} {left} vs {right}, {terrain}, {} width, {runs} samples per direction, 72h limit",
        save.date, sim.terrain.width
    );
    println!("Scenario | MP lost L R | equipment IC lost L R | attack wins L R | L inflicted/lost");
    let aa: Vec<_> = a.iter().collect();
    let bb: Vec<_> = b.iter().collect();
    for (label, mode) in [
        ("Equal frontage", Mode::Width),
        ("Deployed roster", Mode::Roster),
        ("Common IC budget", Mode::Industry),
        ("Common MP budget", Mode::Manpower),
    ] {
        sim.line(label, &aa, &bb, mode);
    }
    let opponents = groups(&b);
    for (name, group) in groups(&a) {
        for (other, enemy) in &opponents {
            sim.line(
                &format!("{}x {name} vs {}x {other}", group.len(), enemy.len()),
                &group,
                enemy,
                Mode::Width,
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn unit(name: &str, soft: f64) -> Unit {
        Unit {
            name: name.into(),
            width: 20.,
            soft,
            hp: 100.,
            org: 50.,
            men: 200.,
            ic: 300.,
            ..Default::default()
        }
    }
    #[test]
    fn reversing_the_report_reverses_losses() {
        let sim = Simulator::new("plains", 8).unwrap();
        let (x, y, z) = (unit("x", 60.), unit("y", 25.), unit("z", 110.));
        for mode in [Mode::Width, Mode::Roster, Mode::Industry, Mode::Manpower] {
            let a = sim.trial(&[&x, &y], &[&z], mode).unwrap();
            let b = sim.trial(&[&z], &[&x, &y], mode).unwrap();
            assert!(a.mp[0] > 0. && a.ic[1] > 0.);
            assert!((a.mp[0] - b.mp[1]).abs() < 1e-9);
            assert!((a.ic[1] - b.ic[0]).abs() < 1e-9);
        }
    }
    #[test]
    fn roster_and_resource_limits() {
        let a = unit("a", 55.);
        let mut dice = Dice::new(9);
        let count = |mode, budget, d: &mut Dice| sample(&[&a], mode, 80., budget, d).len();
        assert_eq!(count(Mode::Roster, f64::INFINITY, &mut dice), 1);
        assert_eq!(count(Mode::Width, f64::INFINITY, &mut dice), 4);
        assert_eq!(count(Mode::Industry, 700., &mut dice), 2);
        assert_eq!(count(Mode::Manpower, 700., &mut dice), 3);
    }
    #[test]
    fn trickleback_only_scales_net_manpower() {
        let sim = Simulator::new("plains", 8).unwrap();
        let mut a = unit("a", 60.);
        let b = unit("b", 60.);
        let before = sim.trial(&[&a], &[&b], Mode::Width).unwrap();
        a.trickleback = 0.25;
        let after = sim.trial(&[&a], &[&b], Mode::Width).unwrap();
        assert!((after.mp[0] - before.mp[0] * 0.75).abs() < 1e-9);
        assert_eq!(before.ic, after.ic);
    }
}
