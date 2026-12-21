//! Prewar army estimates from deployed divisions and current mod definitions.

use crate::battle::Rules;
use crate::config::Config;
use crate::conflicts::Conflicts;
use crate::files::{in_mod, list_files};
use crate::game::Game;
use crate::pdx::{parse, Block, Result};
use crate::save::SavedNation;
use crate::stats::{Armory, DivisionStats};
use std::collections::{HashMap, HashSet};

pub struct Model {
    game: Game,
    ideas: HashMap<String, Block>,
    rules: Rules,
}

/// Army totals and division averages.
#[derive(Clone, Copy, Default, Debug)]
pub struct Power {
    pub soft: f64,
    pub hard: f64,
    pub defense: f64,
    pub breakthrough: f64,
    pub org: f64,
    pub armor: f64,
    pub piercing: f64,
    pub hardness: f64,
    count: f64,
}

fn modifiers(into: &mut HashMap<String, f64>, block: &Block) {
    for node in &block.nodes {
        if node.key.starts_with("army_") || node.key.starts_with("modifier_army_sub_unit_") {
            if let Some(value) = node.as_text().and_then(|s| s.parse::<f64>().ok()) {
                *into.entry(node.key.clone()).or_default() += value;
            }
        }
    }
}

impl Model {
    pub fn game(&self) -> &Game {
        &self.game
    }

    pub fn load() -> Result<Self> {
        let game = Game::new(Conflicts::load(&Config::load()?.focuses())?);
        let mut ideas = HashMap::new();
        for file in list_files(&in_mod(&["common/ideas"])) {
            let parsed = parse(&file, Some(&mut Vec::new()))?;
            for top in parsed.all("ideas").filter_map(|n| n.as_block()) {
                for category in top.nodes.iter().filter_map(|n| n.as_block()) {
                    for node in &category.nodes {
                        if let Some(block) = node.as_block() {
                            ideas.insert(node.key.clone(), block.get_block("modifier"));
                        }
                    }
                }
            }
        }
        Ok(Self {
            game,
            ideas,
            rules: Rules::read(),
        })
    }

    /// Cumulative stages: actual equipment, technology, land doctrine, national ideas.
    pub fn estimate(&self, n: &SavedNation, stage: usize) -> Option<Power> {
        self.reconstruct(n, stage, None)
    }

    /// Slowest line battalion's equipment speed before local modifiers.
    pub fn speed(&self, f: &crate::save::Fielded) -> Option<f64> {
        let mut slow = f64::INFINITY;
        for u in f.template.division.regiments.keys() {
            let unit = self.game.units.get(u)?;
            if unit.get("affects_speed") == Some("no") {
                continue;
            }
            let transport = unit.get("transport")?;
            let speed = |id: &str| {
                self.game
                    .equipment
                    .get(id)?
                    .get("maximum_speed")?
                    .parse::<f64>()
                    .ok()
            };
            let (mut total, mut amount) = (0., 0.);
            for (kind, id, count) in &f.gear {
                if kind == transport {
                    total += count * speed(id).or_else(|| speed(kind))?;
                    amount += count;
                }
            }
            if amount <= 0. {
                return None;
            }
            let bonus = unit
                .get("maximum_speed")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.);
            slow = slow.min(total / amount * (1. + bonus));
        }
        (slow.is_finite() && slow > 0.).then_some(slow)
    }

    /// Preserve each deployed division for battle sampling.
    pub fn roster(&self, n: &SavedNation) -> Option<Vec<DivisionStats>> {
        let (_, units) = self.roster_with_power(n);
        (!units.is_empty()).then_some(units)
    }

    /// Fully modified power and its deployed divisions.
    pub fn roster_with_power(&self, n: &SavedNation) -> (Option<Power>, Vec<DivisionStats>) {
        let mut units = Vec::new();
        let power = self.reconstruct(n, 3, Some(&mut units));
        if power.is_none() {
            units.clear();
        }
        (power, units)
    }

    fn reconstruct(
        &self,
        n: &SavedNation,
        stage: usize,
        mut units: Option<&mut Vec<DivisionStats>>,
    ) -> Option<Power> {
        let r = &n.readiness;
        if n.size() == 0 || r.fielded.len() != n.size() || !r.gear.is_finite() || !r.men.is_finite()
        {
            return None;
        }
        let mut techs = HashSet::new();
        let mut factors = HashMap::new();
        if stage >= 1 {
            for name in &n.techs {
                let Some(b) = self.game.techs.get(name) else {
                    continue;
                };
                if stage < 2
                    && b.get_block_ref("categories")
                        .is_some_and(|c| c.keys().contains(&"cat_land_doctrine"))
                {
                    continue;
                }
                techs.insert(name.clone());
                modifiers(&mut factors, b);
            }
        }
        if stage >= 3 {
            for id in &n.ideas {
                if let Some(block) = self.ideas.get(id) {
                    modifiers(&mut factors, block);
                }
            }
        }
        let mut armory = Armory::fielded(&self.game, techs, factors);
        let mut p = Power::default();
        for field in &r.fielded {
            armory.inventory(field)?;
            let mut d = armory.division("", &field.template.division).ok()?;
            let strength = field.staffing;
            p.count += 1.;
            p.soft += d.soft * strength;
            p.hard += d.hard * strength;
            p.defense += d.defense * strength;
            p.breakthrough += d.breakthrough * strength;
            p.org += d.org;
            p.armor += d.armor;
            p.piercing += d.piercing;
            p.hardness += d.hardness;
            if let Some(out) = units.as_deref_mut() {
                d.name = format!("{} #{}", field.template.name, field.template.id);
                d.men = field.men;
                d.ic = field
                    .gear
                    .iter()
                    .map(|(kind, name, count)| {
                        crate::cost::Costs::get().version_ic(kind, name) * count
                    })
                    .sum();
                d.aa *= strength;
                d.soft *= strength;
                d.hard *= strength;
                d.defense *= strength;
                d.breakthrough *= strength;
                if d.width <= 0. || d.org <= 0. || d.hp <= 0. {
                    return None;
                }
                out.push(d);
            }
        }
        p.org /= p.count;
        p.armor /= p.count;
        p.piercing /= p.count;
        p.hardness /= p.count;
        Some(p)
    }

    /// Expected hits against the other army's mean hardness and protection, weighted by organisation.
    pub fn pressure(&self, a: Power, b: Power) -> f64 {
        let attack = (a.soft * (1. - b.hardness) + a.hard * b.hardness) / a.count;
        let hits = |guard: f64| {
            let covered = attack.min(guard / b.count);
            self.rules.hit_defended * covered + self.rules.hit_open * (attack - covered)
        };
        let hit_rate = (hits(b.defense) + hits(b.breakthrough)) / 2.;
        hit_rate * self.rules.piercing_factor(a.piercing, b.armor) * a.count * a.org
    }

    /// Antisymmetric piercing and armor threshold advantage, positive when `a` out-armors `b`.
    pub fn armor_edge(&self, a: Power, b: Power) -> f64 {
        let fa = self.rules.piercing_factor(a.piercing, b.armor).max(0.05);
        let fb = self.rules.piercing_factor(b.piercing, a.armor).max(0.05);
        let ratio = (fa / fb).ln();
        let cliff = ((a.armor - b.piercing) / 8.).tanh() - ((b.armor - a.piercing) / 8.).tanh();
        if ratio.is_finite() {
            ratio + 0.5 * cliff
        } else {
            0.5 * cliff
        }
    }
}
