//! What the mod's units, equipment and technology files say.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;

use indexmap::{IndexMap, IndexSet};

use crate::conflicts::Conflicts;
use crate::files::{base_name, in_mod, list_all_files, list_files};
use crate::logic::{is_nation, Condition};
use crate::pdx::{parse, parse_shared, Block};

const REQUESTS: &[&str] = &["role_ratio", "build_army"];
/// Equipment more than this share of land units need is common, such as infantry equipment,
/// so it says little about which unit a division is.
const COMMON_SHARE: f64 = 0.2;
const GIFT_FOLDERS: &[&str] = &[
    "common/national_focus",
    "common/decisions",
    "common/ideas",
    "common/scripted_effects",
    "events",
];

pub fn collect(folder: &str, container: &str) -> IndexMap<String, Block> {
    let mut found = IndexMap::new();
    for file in list_files(&in_mod(&[folder])) {
        let mut ignored = Vec::new();
        if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
            for item in parsed.all(container) {
                if let Some(block) = item.as_block() {
                    for node in &block.nodes {
                        if let Some(inner) = node.as_block() {
                            found.insert(node.key.clone(), inner.clone());
                        }
                    }
                }
            }
        }
    }
    found
}

/// Techs a block gives with `set_technology`.
pub fn techs_given_in(block: &Block) -> Vec<String> {
    let mut techs = Vec::new();
    for node in block.walk() {
        if node.key != "set_technology" {
            continue;
        }
        if let Some(inner) = node.as_block() {
            for tech in &inner.nodes {
                if tech.key != "popup" && tech.as_text() != Some("0") {
                    techs.push(tech.key.clone());
                }
            }
        }
    }
    techs
}

pub struct ResearchRule {
    pub name: String,
    pub locked: bool,
    pub needs: Vec<String>,
    pub parents: Vec<String>,
    pub granters: Vec<String>,
}

pub struct Game {
    pub conflicts: Conflicts,
    pub units: IndexMap<String, Block>,
    pub equipment: IndexMap<String, Block>,
    pub techs: IndexMap<String, Block>,
    /// For each tech, the techs that lead to it.
    pub parents: HashMap<String, Vec<String>>,
    /// For each tech, the techs that give it for free. Doctrines do this.
    pub granted_by: HashMap<String, Vec<String>>,
    /// For each unit, the techs that unlock it.
    pub unlocked_by: HashMap<String, Vec<String>>,
    /// blocked_ techs can never be researched, which is how the mod locks tech away.
    pub rules: Vec<ResearchRule>,
    pub start: IndexMap<String, IndexSet<String>>,
    pub reachable: HashMap<String, HashSet<String>>,
    /// For each role, the conditions of the strategies that ask for it.
    pub requests: HashMap<String, Vec<(Condition, Condition)>>,
    pub land_equipment: Option<HashSet<String>>,
}

impl Game {
    pub fn new(mut conflicts: Conflicts) -> Self {
        let units = collect("common/units", "sub_units");
        crate::chains::set_unit_groups(&units);
        let equipment = collect("common/units/equipment", "equipments");
        let techs = collect("common/technologies", "technologies");

        let mut parents: HashMap<String, Vec<String>> = HashMap::new();
        let mut granted_by: HashMap<String, Vec<String>> = HashMap::new();
        let mut unlocked_by: HashMap<String, Vec<String>> = HashMap::new();

        for (name, tech) in &techs {
            for path in tech.all("path") {
                if let Some(target) = path.as_block().and_then(|b| b.get("leads_to_tech")) {
                    parents
                        .entry(target.to_string())
                        .or_default()
                        .push(name.clone());
                }
            }
            for given in techs_given_in(tech) {
                granted_by.entry(given).or_default().push(name.clone());
            }
            for unit in tech.get_block("enable_subunits").keys() {
                unlocked_by
                    .entry(unit.to_string())
                    .or_default()
                    .push(name.clone());
            }
        }

        let mut rules = Vec::new();
        for (name, tech) in &techs {
            let mut needs = Vec::new();
            for dep in tech.all("dependencies") {
                if let Some(b) = dep.as_block() {
                    needs.extend(b.keys().into_iter().map(str::to_string));
                }
            }
            rules.push(ResearchRule {
                name: name.clone(),
                locked: name.starts_with("blocked_"),
                needs,
                parents: parents.get(name).cloned().unwrap_or_default(),
                granters: granted_by.get(name).cloned().unwrap_or_default(),
            });
        }

        let start = Self::starting_techs();
        let mut requests: HashMap<String, Vec<(Condition, Condition)>> = HashMap::new();
        for file in list_files(&in_mod(&["common", "ai_strategy"])) {
            if let Ok(parsed) = parse_shared(&file) {
                for node in &parsed.nodes {
                    let Some(block) = node.as_block() else {
                        continue;
                    };
                    let allowed = conflicts.logic.conditions(&block.get_block("allowed"));
                    let enable = conflicts.logic.conditions(&block.get_block("enable"));
                    for strat in block.all("ai_strategy") {
                        let Some(sb) = strat.as_block() else { continue };
                        let ty = sb.get("type").unwrap_or("");
                        let val: f64 = sb.get("value").and_then(|v| v.parse().ok()).unwrap_or(0.0);
                        if REQUESTS.contains(&ty) && val > 0.0 {
                            if let Some(id) = sb.get("id") {
                                requests
                                    .entry(id.to_string())
                                    .or_default()
                                    .push((allowed.clone(), enable.clone()));
                            }
                        }
                    }
                }
            }
        }

        let mut game = Self {
            conflicts,
            units,
            equipment,
            techs,
            parents,
            granted_by,
            unlocked_by,
            rules,
            start,
            reachable: HashMap::new(),
            requests,
            land_equipment: None,
        };

        let tags: Vec<String> = game.start.keys().cloned().collect();
        for tag in tags {
            let techs: Vec<String> = game.start[&tag].iter().cloned().collect();
            let reach = game.reachable_from(techs.iter().map(String::as_str));
            game.reachable.insert(tag, reach);
        }
        game
    }

    /// Starting techs of every nation that owns land.
    fn starting_techs() -> IndexMap<String, IndexSet<String>> {
        let mut owners = HashSet::new();
        for parsed in states() {
            for node in parsed.walk() {
                if node.key == "owner" {
                    if let Some(v) = node.as_text() {
                        owners.insert(v.to_string());
                    }
                }
            }
        }
        let mut start = IndexMap::new();
        for file in list_files(&in_mod(&["history", "countries"])) {
            let name = base_name(&file);
            if name.len() < 3 {
                continue;
            }
            let tag = name[..3].to_string();
            if !owners.contains(&tag) {
                continue;
            }
            let mut ignored = Vec::new();
            let mut techs = IndexSet::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                for tech in techs_given_in(&parsed) {
                    techs.insert(tech);
                }
            }
            start.insert(tag, techs);
        }
        start
    }

    pub fn military_factories(&self, tag: &str) -> f64 {
        let mut sum = 0.0;
        for parsed in states() {
            let history = parsed.get_block("state").get_block("history");
            if history.get("owner") != Some(tag) {
                continue;
            }
            sum += history
                .get_block("buildings")
                .get("arms_factory")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
        }
        sum
    }

    /// The nations that own a state when the game starts.
    pub fn owners_at_start() -> HashSet<String> {
        states()
            .iter()
            .filter_map(|parsed| {
                parsed
                    .get_block("state")
                    .get_block("history")
                    .get("owner")
                    .map(str::to_string)
            })
            .collect()
    }

    /// Every tech that can be researched from these, repeating until nothing new opens.
    pub fn reachable_from<'a>(&self, techs: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
        let mut known: HashSet<String> = techs.into_iter().map(str::to_string).collect();
        let mut waiting: Vec<&ResearchRule> = self.rules.iter().collect();
        loop {
            let before = waiting.len();
            let mut still_waiting = Vec::new();
            for rule in waiting {
                if known.contains(&rule.name) {
                    continue;
                }
                let researchable = !rule.locked
                    && rule.needs.iter().all(|n| known.contains(n))
                    && (rule.parents.is_empty() || rule.parents.iter().any(|p| known.contains(p)));
                if !researchable && !rule.granters.iter().any(|g| known.contains(g)) {
                    still_waiting.push(rule);
                    continue;
                }
                known.insert(rule.name.clone());
            }
            waiting = still_waiting;
            if waiting.len() >= before {
                break;
            }
        }
        known
    }

    pub fn requests_for(&self, role: &str) -> &[(Condition, Condition)] {
        self.requests.get(role).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn asks_for(&self, role: &str, tag: &str) -> bool {
        let nation = is_nation(tag);
        self.requests_for(role)
            .iter()
            .any(|(allowed, enable)| self.conflicts.logic.possible(&[&nation, allowed, enable]))
    }

    pub fn techs_for(&self, unit: &str) -> &[String] {
        self.unlocked_by.get(unit).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn has_unit(&self, unit: &str, techs: &HashSet<String>) -> bool {
        let Some(block) = self.units.get(unit) else {
            return false;
        };
        let unlocked = self.techs_for(unit);
        if unlocked.is_empty() {
            return block.get("active") != Some("no");
        }
        unlocked.iter().any(|t| techs.contains(t))
    }

    /// The equipment that sets a unit apart, skipping what every unit needs.
    pub fn equipment_of(&self, unit: &str) -> Option<String> {
        let settings = self.units.get(unit)?;
        let mut needs = Vec::new();
        for node in settings.all("need") {
            if let Some(b) = node.as_block() {
                needs.extend(b.keys().into_iter().map(str::to_string));
            }
        }
        if let Some(transport) = settings.get("transport") {
            if needs.iter().any(|n| n == transport) {
                return Some(transport.to_string());
            }
        }
        let common = self.common_equipment();
        needs
            .iter()
            .find(|n| !common.contains(n.as_str()))
            .or_else(|| needs.first())
            .cloned()
    }

    /// Equipment so many land units (those with a `group`) need that it doesn't tell them
    /// apart, from the unit files.
    pub fn common_equipment(&self) -> HashSet<String> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut land = 0usize;
        for settings in self.units.values() {
            if settings.get("group").is_none() {
                continue;
            }
            land += 1;
            let mut seen = HashSet::new();
            for node in settings.all("need") {
                if let Some(b) = node.as_block() {
                    for k in b.keys() {
                        if seen.insert(k.to_string()) {
                            *counts.entry(k.to_string()).or_default() += 1;
                        }
                    }
                }
            }
        }
        counts
            .into_iter()
            .filter(|(_, n)| *n as f64 > land as f64 * COMMON_SHARE)
            .map(|(k, _)| k)
            .collect()
    }

    pub fn techs_for_equipment(&self, archetype: &str) -> Vec<String> {
        let mut found = Vec::new();
        for (name, tech) in &self.techs {
            let enabled = tech.get_block("enable_equipments");
            if enabled.keys().into_iter().any(|eq| {
                self.equipment.get(eq).and_then(|b| b.get("archetype")) == Some(archetype)
            }) {
                found.push(name.clone());
            }
        }
        found
    }

    /// Files that give any of these techs, whoever they are for.
    pub fn files_giving(&self, techs: &[String]) -> Vec<String> {
        let mut files = BTreeSet::new();
        for folder in GIFT_FOLDERS {
            for file in list_all_files(&in_mod(&[folder])) {
                let Ok(bytes) = fs::read(&file) else { continue };
                let text = String::from_utf8_lossy(&bytes);
                // a cheap text search first, so only files that might give one of the techs get
                // parsed.
                if !text.contains("set_technology") || !techs.iter().any(|t| text.contains(t)) {
                    continue;
                }
                let mut ignored = Vec::new();
                if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                    let given = techs_given_in(&parsed);
                    if given.iter().any(|g| techs.contains(g)) {
                        files.insert(base_name(&file));
                    }
                }
            }
        }
        files.into_iter().collect()
    }
}

/// Every state history file, parsed once and shared.
fn states() -> Vec<std::sync::Arc<Block>> {
    list_files(&in_mod(&["history", "states"]))
        .iter()
        .filter_map(|file| parse_shared(file).ok())
        .collect()
}
