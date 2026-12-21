//! What divisions cost to equip, and how many special forces battalions they use.
//!
//! IC: each battalion's `need` times its equipment's `build_cost_ic`. An equipment version
//! without its own cost takes its parent's, then its archetype's. Which version the AI builds
//! isn't read yet, so costs are given for the cheapest and dearest versions, or for the dearest
//! one a nation has researched.
//!
//! Special forces: units with `special_forces = yes`. The cap is NCountry.SPECIAL_FORCES_CAP_BASE
//! times the other battalions, at least SPECIAL_FORCES_CAP_MIN, before modifiers from ideas, techs
//! and focuses, which aren't read yet.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use crate::game::{collect, Game};
use crate::match_div::Division;
use crate::pdx::Block;

pub struct Costs {
    needs: HashMap<String, IndexMap<String, f64>>,
    special: HashSet<String>,
    /// archetype -> (version, IC, techs that unlock it)
    versions: HashMap<String, Vec<(String, f64, Vec<String>)>>,
    pub cap_base: f64,
    pub cap_min: f64,
    pub factory_speed: f64,
}

impl Costs {
    /// Equipment needed by one deployed design.
    pub fn requirements(&self, d: &Division) -> Option<HashMap<String, f64>> {
        let mut result = HashMap::new();
        for (unit, n) in &d.units {
            for (eq, count) in self.needs.get(unit)? {
                *result.entry(eq.clone()).or_default() += count * n;
            }
        }
        Some(result)
    }

    /// The equipment one battalion or support company needs, by archetype.
    pub fn needs_of(&self, unit: &str) -> Option<&IndexMap<String, f64>> {
        self.needs.get(unit)
    }

    /// Equipment versions indexed by their saved design names.
    pub fn archetypes(&self) -> HashMap<&str, &str> {
        self.versions
            .iter()
            .flat_map(|(a, vs)| vs.iter().map(move |(v, _, _)| (v.as_str(), a.as_str())))
            .collect()
    }

    pub fn new(game: &Game) -> Self {
        Self::from(&game.units, &game.equipment, &game.techs)
    }

    /// `from_files`, read once and shared: the tool never writes units, equipment or techs.
    pub fn get() -> &'static Self {
        static ONE: std::sync::OnceLock<Costs> = std::sync::OnceLock::new();
        ONE.get_or_init(Self::from_files)
    }

    /// Reads the files itself, for when there's no Game.
    pub fn from_files() -> Self {
        let units = collect("common/units", "sub_units");
        let equipment = collect("common/units/equipment", "equipments");
        let techs = collect("common/technologies", "technologies");
        Self::from(&units, &equipment, &techs)
    }

    fn from(
        units: &IndexMap<String, Block>,
        equipment: &IndexMap<String, Block>,
        techs: &IndexMap<String, Block>,
    ) -> Self {
        let mut needs = HashMap::new();
        let mut special = HashSet::new();
        for (unit, block) in units {
            let mut need = IndexMap::new();
            for node in block.all("need") {
                if let Some(b) = node.as_block() {
                    for n in &b.nodes {
                        let count = n
                            .as_text()
                            .and_then(|t| t.parse::<f64>().ok())
                            .unwrap_or(0.0);
                        *need.entry(n.key.clone()).or_insert(0.0) += count;
                    }
                }
            }
            needs.insert(unit.clone(), need);
            if block.get("special_forces") == Some("yes") {
                special.insert(unit.clone());
            }
        }

        let mut unlocks: HashMap<String, Vec<String>> = HashMap::new();
        for (tech, block) in techs {
            for eq in block.get_block("enable_equipments").keys() {
                unlocks
                    .entry(eq.to_string())
                    .or_default()
                    .push(tech.clone());
            }
        }
        let own_cost = |name: &str| -> Option<f64> {
            equipment
                .get(name)
                .and_then(|b| b.get("build_cost_ic"))
                .and_then(|s| s.parse().ok())
        };
        let mut versions: HashMap<String, Vec<(String, f64, Vec<String>)>> = HashMap::new();
        for (name, block) in equipment {
            if block.get("is_archetype") == Some("yes") {
                continue;
            }
            let Some(archetype) = block.get("archetype") else {
                continue;
            };
            let mut cost = own_cost(name);
            let mut current = block.get("parent").map(str::to_string);
            let mut steps = 0;
            while cost.is_none() && steps < 20 {
                match current {
                    Some(p) => {
                        cost = own_cost(&p);
                        current = equipment
                            .get(&p)
                            .and_then(|b| b.get("parent"))
                            .map(str::to_string);
                    }
                    None => break,
                }
                steps += 1;
            }
            let cost = cost.or_else(|| own_cost(archetype));
            if let Some(cost) = cost {
                versions.entry(archetype.to_string()).or_default().push((
                    name.clone(),
                    cost,
                    unlocks.get(name).cloned().unwrap_or_default(),
                ));
            }
        }

        Self {
            needs,
            special,
            versions,
            cap_base: crate::defines::Defines::get().num("NCountry.SPECIAL_FORCES_CAP_BASE"),
            cap_min: crate::defines::Defines::get().num("NCountry.SPECIAL_FORCES_CAP_MIN"),
            factory_speed: crate::defines::Defines::get().num("NProduction.BASE_FACTORY_SPEED_MIL"),
        }
    }

    /// The cheapest and dearest version of an equipment archetype. Equipment with no versions,
    /// such as a version named directly, uses its own cost.
    fn range_of(&self, archetype: &str) -> (f64, f64) {
        match self.versions.get(archetype) {
            Some(list) if !list.is_empty() => {
                let low = list.iter().map(|v| v.1).fold(f64::INFINITY, f64::min);
                let high = list.iter().map(|v| v.1).fold(0.0, f64::max);
                (low, high)
            }
            _ => (0.0, 0.0),
        }
    }

    /// The dearest version researched, or with no unlocking tech; the cheapest if none is.
    fn researched(&self, archetype: &str, techs: &HashSet<String>) -> f64 {
        let Some(list) = self.versions.get(archetype) else {
            return 0.0;
        };
        let have = list
            .iter()
            .filter(|v| v.2.is_empty() || v.2.iter().any(|t| techs.contains(t)))
            .map(|v| v.1)
            .fold(None, |a: Option<f64>, c| Some(a.map_or(c, |a| a.max(c))));
        have.unwrap_or_else(|| self.range_of(archetype).0)
    }

    fn per_unit(
        &self,
        units: &IndexMap<String, f64>,
        price: impl Fn(&str) -> (f64, f64),
    ) -> (f64, f64) {
        let mut total = (0.0, 0.0);
        for (unit, count) in units {
            for (eq, n) in self.needs.get(unit).into_iter().flatten() {
                let (low, high) = price(eq);
                total.0 += count * n * low;
                total.1 += count * n * high;
            }
        }
        total
    }

    /// The IC of one piece of an equipment version, or of the archetype's cheapest version when
    /// it's the archetype itself.
    pub fn version_ic(&self, archetype: &str, version: &str) -> f64 {
        self.versions
            .get(archetype)
            .and_then(|list| list.iter().find(|v| v.0 == version))
            .map(|v| v.1)
            .unwrap_or_else(|| self.range_of(archetype).0)
    }

    /// IC to equip one division, from the cheapest to the dearest equipment versions.
    pub fn division_ic(&self, division: &Division) -> (f64, f64) {
        self.per_unit(&division.units, |eq| self.range_of(eq))
    }

    /// IC to equip one division with the dearest versions these techs give.
    pub fn division_ic_with(&self, division: &Division, techs: &HashSet<String>) -> f64 {
        self.per_unit(&division.units, |eq| {
            let c = self.researched(eq, techs);
            (c, c)
        })
        .1
    }

    /// IC for the equipment `to` has beyond `from`, with these techs.
    pub fn refit_ic(&self, from: &Division, to: &Division, techs: &HashSet<String>) -> f64 {
        let mut extra = IndexMap::new();
        for (unit, &n) in &to.units {
            let have = from.units.get(unit).copied().unwrap_or(0.0);
            if n > have {
                extra.insert(unit.clone(), n - have);
            }
        }
        self.per_unit(&extra, |eq| {
            let c = self.researched(eq, techs);
            (c, c)
        })
        .1
    }

    pub fn is_special(&self, unit: &str) -> bool {
        self.special.contains(unit)
    }

    /// Special forces battalions and companies in a division.
    pub fn special_in(&self, division: &Division) -> f64 {
        division
            .units
            .iter()
            .filter(|(u, _)| self.is_special(u))
            .map(|(_, n)| n)
            .sum()
    }

    /// The special forces cap before modifiers, for this many other battalions.
    pub fn base_cap(&self, other_battalions: f64) -> f64 {
        (other_battalions * self.cap_base).max(self.cap_min)
    }

    /// IC a day from this many military factories at full efficiency, before modifiers.
    pub fn daily_ic(&self, factories: f64) -> f64 {
        factories * self.factory_speed
    }
}
