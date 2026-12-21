//! Division combat stats, from the mod's unit, equipment and technology files.
//!
//! Measured in game: a battalion's attack is its equipment's stat, not times how many it needs,
//! and a division's soft attack is the sum of its battalions'. Organisation is their average and
//! strength their sum.
//!
//! Not measured, and listed by the `battle` command so its numbers can be checked against the
//! division designer:
//! - an equipment version has its archetype's stats, with the ones it sets itself replaced;
//! - a nation uses the researched version with the highest `priority`;
//! - a battalion with several equipments adds their attack, defense and breakthrough, and takes
//!   the highest piercing, armor and hardness;
//! - the unit's own stat lines (`soft_attack = -0.2`) and the techs' unit and category bonuses
//!   add up to one factor, and the techs' equipment bonuses make another;
//! - tech bonuses to `max_organisation` and `max_strength` are flat, the rest are factors;
//! - piercing and armor are ARMOR_VS_AVERAGE (PEN_VS_AVERAGE) times the highest battalion's plus
//!   the rest times the average, and hardness is the average, over battalions and companies.
//!
//! Left out: national spirits, support companies' `battalion_mult`, experience, generals.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use crate::cost::Costs;
use crate::defines::Defines;
use crate::game::Game;
use crate::match_div::Division;
use crate::pdx::Block;

const KEYS: [&str; 10] = [
    "soft_attack",
    "hard_attack",
    "ap_attack",
    "defense",
    "breakthrough",
    "armor_value",
    "hardness",
    "max_organisation",
    "max_strength",
    "air_attack",
];
const SOFT: usize = 0;
const HARD: usize = 1;
const PIERCING: usize = 2;
const DEFENSE: usize = 3;
const BREAKTHROUGH: usize = 4;
const ARMOR: usize = 5;
const HARDNESS: usize = 6;
const ORG: usize = 7;
const HP: usize = 8;
const AA: usize = 9;
/// Stats a battalion takes the highest of when it has several equipments.
const HIGHEST: [usize; 3] = [PIERCING, ARMOR, HARDNESS];
/// Stats tech bonuses add to instead of multiplying.
const FLAT: [usize; 2] = [ORG, HP];

type Values = [f64; 10];

fn values_in(block: &Block) -> Values {
    let mut v = [0.0; 10];
    for (i, key) in KEYS.iter().enumerate() {
        if let Some(n) = block.get(key).and_then(|s| s.parse::<f64>().ok()) {
            v[i] = n;
        }
    }
    v
}

fn add(into: &mut Values, from: &Values) {
    for i in 0..into.len() {
        into[i] += from[i];
    }
}

/// One battalion or support company, ready for battle.
#[derive(Debug, Clone, Copy, Default)]
pub struct Battalion {
    pub aa: f64,
    pub soft: f64,
    pub hard: f64,
    pub piercing: f64,
    pub defense: f64,
    pub breakthrough: f64,
    pub armor: f64,
    pub hardness: f64,
    pub org: f64,
    pub hp: f64,
    pub men: f64,
    pub trickleback: f64,
    pub width: f64,
    pub ic: f64,
}

/// A whole division's combat stats.
#[derive(Debug, Clone, Default)]
pub struct DivisionStats {
    pub name: String,
    pub aa: f64,
    pub soft: f64,
    pub hard: f64,
    pub piercing: f64,
    pub defense: f64,
    pub breakthrough: f64,
    pub armor: f64,
    pub hardness: f64,
    pub org: f64,
    pub hp: f64,
    pub men: f64,
    pub trickleback: f64,
    pub width: f64,
    pub ic: f64,
}

/// What a set of techs adds: by equipment archetype, and by unit or unit category.
#[derive(Default)]
struct Bonuses {
    trickleback: HashMap<String, f64>,
    equipment: HashMap<String, Values>,
    unit: HashMap<String, Values>,
}

/// Works out stats for one nation's techs, or for the base equipment with none.
pub struct Armory<'a> {
    game: &'a Game,
    costs: Option<Costs>,
    field: Option<HashMap<String, Values>>,
    modifiers: HashMap<String, f64>,
    techs: Option<HashSet<String>>,
    bonuses: Bonuses,
    /// archetype -> the version used
    versions: HashMap<String, String>,
}

impl<'a> Armory<'a> {
    pub fn new(game: &'a Game, techs: Option<HashSet<String>>) -> Self {
        let costs = Costs::new(game);
        let mut armory = Self {
            game,
            costs: Some(costs),
            field: None,
            modifiers: HashMap::new(),
            techs,
            bonuses: Bonuses::default(),
            versions: HashMap::new(),
        };
        armory.bonuses = armory.read_bonuses();
        armory.versions = armory.pick_versions();
        armory
    }

    /// Fielded equipment supplies the actual versions and quantities.
    pub fn fielded(
        game: &'a Game,
        techs: HashSet<String>,
        modifiers: HashMap<String, f64>,
    ) -> Self {
        let mut a = Self {
            game,
            costs: None,
            field: None,
            modifiers,
            techs: Some(techs),
            bonuses: Bonuses::default(),
            versions: HashMap::new(),
        };
        a.bonuses = a.read_bonuses();
        a
    }

    /// Mix versions within the division, including any shortage.
    pub fn inventory(&mut self, division: &crate::save::Fielded) -> Option<()> {
        let need = Costs::get().requirements(&division.template.division)?;
        let mut actual = HashMap::<String, Values>::new();
        let mut amounts = HashMap::<String, f64>::new();
        self.field = None;
        for (kind, name, count) in &division.gear {
            self.game.equipment.get(name)?;
            self.versions.insert(kind.clone(), name.clone());
            let mut v = self.equipment_values(kind);
            for x in &mut v {
                *x *= count;
            }
            add(actual.entry(kind.clone()).or_default(), &v);
            *amounts.entry(kind.clone()).or_default() += count;
        }
        for (kind, v) in &mut actual {
            let denom = need.get(kind)?.max(amounts[kind]);
            if denom > 0. {
                for x in v {
                    *x /= denom;
                }
            }
        }
        self.field = Some(actual);
        Some(())
    }

    fn is_archetype(&self, name: &str) -> bool {
        self.game
            .equipment
            .get(name)
            .and_then(|b| b.get("is_archetype"))
            == Some("yes")
    }

    fn read_bonuses(&self) -> Bonuses {
        let mut bonuses = Bonuses::default();
        let Some(techs) = &self.techs else {
            return bonuses;
        };
        for tech in techs {
            let Some(block) = self.game.techs.get(tech) else {
                continue;
            };
            for node in &block.nodes {
                let Some(inner) = node.as_block() else {
                    continue;
                };
                let key = node.key.as_str();
                if let Some(amount) = inner
                    .get("casualty_trickleback")
                    .and_then(|s| s.parse::<f64>().ok())
                {
                    *bonuses.trickleback.entry(key.into()).or_default() += amount;
                }
                let target = if self.is_archetype(key) {
                    &mut bonuses.equipment
                } else if key.starts_with("category_") || self.game.units.contains_key(key) {
                    &mut bonuses.unit
                } else {
                    continue;
                };
                add(
                    target.entry(key.to_string()).or_insert([0.0; 10]),
                    &values_in(inner),
                );
            }
        }
        bonuses
    }

    /// For each archetype, the researched version with the highest `priority`; the archetype
    /// itself with no techs given.
    fn pick_versions(&self) -> HashMap<String, String> {
        let mut picked: HashMap<String, (String, f64)> = HashMap::new();
        let Some(techs) = &self.techs else {
            return HashMap::new();
        };
        let mut unlocks: HashMap<String, Vec<&str>> = HashMap::new();
        for (tech, block) in &self.game.techs {
            for eq in block.get_block("enable_equipments").keys() {
                unlocks
                    .entry(eq.to_string())
                    .or_default()
                    .push(tech.as_str());
            }
        }
        for (name, block) in &self.game.equipment {
            let Some(archetype) = block.get("archetype") else {
                continue;
            };
            let by = unlocks.get(name);
            let have = by.map_or(true, |list| list.iter().any(|t| techs.contains(*t)));
            if !have {
                continue;
            }
            let priority = block
                .get("priority")
                .and_then(|p| p.parse::<f64>().ok())
                .unwrap_or(0.0);
            let better = picked.get(archetype).map_or(true, |(_, p)| priority >= *p);
            if better {
                picked.insert(archetype.to_string(), (name.clone(), priority));
            }
        }
        picked.into_iter().map(|(a, (v, _))| (a, v)).collect()
    }

    /// The version used for an archetype, or the archetype itself.
    pub fn version_of(&self, archetype: &str) -> String {
        self.versions
            .get(archetype)
            .cloned()
            .unwrap_or_else(|| archetype.to_string())
    }

    fn equipment_values(&self, archetype: &str) -> Values {
        if let Some(field) = &self.field {
            return field.get(archetype).copied().unwrap_or_default();
        }
        let mut v = self
            .game
            .equipment
            .get(archetype)
            .map(values_in)
            .unwrap_or([0.0; 10]);
        let version = self.version_of(archetype);
        if version != archetype {
            if let Some(block) = self.game.equipment.get(&version) {
                for (i, key) in KEYS.iter().enumerate() {
                    if let Some(n) = block.get(key).and_then(|s| s.parse::<f64>().ok()) {
                        v[i] = n;
                    }
                }
            }
        }
        if let Some(bonus) = self.bonuses.equipment.get(archetype) {
            for i in 0..v.len() {
                v[i] *= 1.0 + bonus[i];
            }
        }
        v
    }

    fn ic_of(&self, archetype: &str) -> f64 {
        self.costs
            .as_ref()
            .map_or(0., |c| c.version_ic(archetype, &self.version_of(archetype)))
    }

    /// One battalion's stats, or None for a unit the files don't have.
    pub fn battalion(&self, unit: &str) -> Option<Battalion> {
        let block = self.game.units.get(unit)?;
        let own = values_in(block);
        let mut equipment = [0.0; 10];
        let mut ic = 0.0;
        for need in block.all("need") {
            let Some(needs) = need.as_block() else {
                continue;
            };
            for n in &needs.nodes {
                let count = n
                    .as_text()
                    .and_then(|t| t.parse::<f64>().ok())
                    .unwrap_or(0.0);
                let v = self.equipment_values(&n.key);
                for i in 0..v.len() {
                    if HIGHEST.contains(&i) {
                        equipment[i] = f64::max(equipment[i], v[i]);
                    } else {
                        equipment[i] += v[i];
                    }
                }
                ic += count * self.ic_of(&n.key);
            }
        }
        let mut factor = [0.0; 10];
        let mut flat = [0.0; 10];
        let categories = block.get_block("categories");
        let mut names: Vec<&str> = vec![unit];
        names.extend(categories.keys());
        let mut trickleback = block
            .get("casualty_trickleback")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.);
        for name in names {
            trickleback += self
                .bonuses
                .trickleback
                .get(name)
                .copied()
                .unwrap_or_default();
            if let Some(bonus) = self.bonuses.unit.get(name) {
                for i in 0..bonus.len() {
                    if FLAT.contains(&i) {
                        flat[i] += bonus[i];
                    } else {
                        factor[i] += bonus[i];
                    }
                }
            }
        }
        let mut attack = 0.;
        let mut defense = 0.;
        let mut org_factor = 0.;
        if !self.modifiers.is_empty() {
            let get = |key: &str| self.modifiers.get(key).copied().unwrap_or_default();
            attack += get("army_attack_factor");
            defense += get("army_defence_factor");
            org_factor += get("army_org_factor");
            for key in std::iter::once(unit).chain(categories.keys()) {
                let prefix = format!("modifier_army_sub_unit_{key}");
                attack += get(&format!("{prefix}_attack_factor"));
                defense += get(&format!("{prefix}_defence_factor"));
                org_factor += get(&format!("{prefix}_organisation_factor"));
            }
            for kind in block.get_block("type").keys() {
                attack += get(&format!("army_{kind}_attack_factor"));
                defense += get(&format!("army_{kind}_defence_factor"));
            }
        }
        let stat = |i: usize| (equipment[i] * (1.0 + own[i] + factor[i])).max(0.0);
        Some(Battalion {
            aa: stat(AA),
            soft: stat(SOFT) * (1. + attack).max(0.),
            hard: stat(HARD) * (1. + attack).max(0.),
            piercing: stat(PIERCING),
            defense: stat(DEFENSE) * (1. + defense).max(0.),
            breakthrough: stat(BREAKTHROUGH) * (1. + defense).max(0.),
            armor: stat(ARMOR),
            hardness: stat(HARDNESS).min(1.0),
            org: (own[ORG] + flat[ORG]) * (1. + org_factor).max(0.),
            men: block
                .get("manpower")
                .and_then(|s| s.parse().ok())
                .unwrap_or_default(),
            trickleback,
            hp: own[HP] + flat[HP],
            width: block
                .get("combat_width")
                .and_then(|w| w.parse::<f64>().ok())
                .unwrap_or(0.0),
            ic,
        })
    }

    /// A division's stats. Units the files don't have are named in the error.
    pub fn division(&self, name: &str, division: &Division) -> Result<DivisionStats, String> {
        let defines = Defines::get();
        let armor_weight = defines.num("NMilitary.ARMOR_VS_AVERAGE");
        let pen_weight = defines.num("NMilitary.PEN_VS_AVERAGE");
        let mut d = DivisionStats {
            name: name.to_string(),
            ..Default::default()
        };
        let mut count = 0.0;
        let (mut org, mut armor, mut piercing, mut hardness) = (0.0, 0.0, 0.0, 0.0);
        let (mut top_armor, mut top_piercing) = (0.0f64, 0.0f64);
        for (unit, &n) in &division.units {
            let b = self
                .battalion(unit)
                .ok_or_else(|| format!("{unit} isn't a unit in common/units"))?;
            count += n;
            d.aa += n * b.aa;
            d.soft += n * b.soft;
            d.hard += n * b.hard;
            d.defense += n * b.defense;
            d.breakthrough += n * b.breakthrough;
            d.hp += n * b.hp;
            d.men += n * b.men;
            d.trickleback += n * b.trickleback;
            d.width += n * b.width;
            d.ic += n * b.ic;
            org += n * b.org;
            armor += n * b.armor;
            piercing += n * b.piercing;
            hardness += n * b.hardness;
            top_armor = top_armor.max(b.armor);
            top_piercing = top_piercing.max(b.piercing);
        }
        if count == 0.0 {
            return Err(format!("{name} has no battalions"));
        }
        d.org = org / count;
        d.hardness = hardness / count;
        d.armor = armor_weight * top_armor + (1.0 - armor_weight) * armor / count;
        d.piercing = pen_weight * top_piercing + (1.0 - pen_weight) * piercing / count;
        Ok(d)
    }

    /// The versions in use, for showing which equipment the stats come from.
    pub fn versions_used(&self, division: &Division) -> IndexMap<String, String> {
        let mut used = IndexMap::new();
        for unit in division.units.keys() {
            let Some(block) = self.game.units.get(unit) else {
                continue;
            };
            for need in block.all("need") {
                let Some(needs) = need.as_block() else {
                    continue;
                };
                for n in &needs.nodes {
                    used.insert(n.key.clone(), self.version_of(&n.key));
                }
            }
        }
        used
    }
}
