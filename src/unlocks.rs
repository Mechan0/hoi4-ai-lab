//! Which techs unlock each battalion and support company, so every generated template checks
//! that it can be built, and what it takes to research them: the prerequisites, the techs the
//! AI can never research, and the ahead of time penalty.
//!
//! A tech that several techs lead to (`leads_to_tech`) needs only one of them, but it needs all
//! of its `dependencies`: both measured in a test's saves. Nations researched techs with two
//! leading techs while holding one; techs with several dependencies were only ever had without
//! one when that one was `blocked_tech`, which can't be researched, so they'd been given. The
//! mod uses that to mark techs that are only given.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::files::{in_mod, list_files};
use crate::logic::{has_tech, not, or, techs_named, Condition, Logic};
use crate::pdx::{parse, setting, setting_block, Block, Node};

pub struct Unlocks {
    /// unit -> the techs that unlock it, in the order found
    techs: HashMap<String, Vec<String>>,
    /// units every nation has from the start (`active = yes`, or no `active`)
    active: HashSet<String>,
    /// tech -> the techs that lead to it
    parents: HashMap<String, Vec<String>>,
    /// tech -> its `dependencies`, all of which it needs
    dependencies: HashMap<String, Vec<String>>,
    /// tech -> its `start_year`
    start_year: HashMap<String, f64>,
    /// techs with `allow = { always = no }`: never researched, only given
    never: HashSet<String>,
    /// tech -> the files whose `set_technology` gives it
    given: HashMap<String, Vec<String>>,
    /// every tech in the tech files
    defined: HashSet<String>,
    /// techs something gives after the start: a focus, event, decision or effect, or a dated
    /// entry in a nation's history
    given_later: HashSet<String>,
    /// every tech some nation starts with or can be given
    held_somewhere: HashSet<String>,
}

/// What a unit takes to research.
pub enum Research {
    /// every nation has it, or the techs already held cover it
    Have,
    /// these techs, in research order, with the latest `start_year` among them
    Path(Vec<String>, Option<f64>),
    /// nothing researchable unlocks it: only these files give its techs
    #[allow(dead_code)]
    Given(Vec<String>),
    /// nothing unlocks it at all
    Never,
}

impl Unlocks {
    pub fn get() -> &'static Unlocks {
        static ONE: OnceLock<Unlocks> = OnceLock::new();
        ONE.get_or_init(Unlocks::load)
    }

    fn load() -> Self {
        let mut active = HashSet::new();
        for file in list_files(&in_mod(&["common", "units"])) {
            let Ok(root) = parse(&file, None) else {
                continue;
            };
            for node in &root.get_block("sub_units").nodes {
                let Some(b) = node.as_block() else { continue };
                if b.get("active") != Some("no") {
                    active.insert(node.key.clone());
                }
            }
        }
        let mut techs: HashMap<String, Vec<String>> = HashMap::new();
        let mut parents: HashMap<String, Vec<String>> = HashMap::new();
        for file in list_files(&in_mod(&["common", "technologies"])) {
            let Ok(root) = parse(&file, None) else {
                continue;
            };
            for tech in &root.get_block("technologies").nodes {
                let Some(b) = tech.as_block() else { continue };
                for path in b.all("path") {
                    let Some(pb) = path.as_block() else { continue };
                    if let Some(child) = pb.get("leads_to_tech") {
                        parents
                            .entry(child.to_string())
                            .or_default()
                            .push(tech.key.clone());
                    }
                }
                for unit in b.get_block("enable_subunits").keys() {
                    let list = techs.entry(unit.to_string()).or_default();
                    if !list.contains(&tech.key) {
                        list.push(tech.key.clone());
                    }
                }
            }
        }
        let given = given_techs();
        let mut start_year = HashMap::new();
        let mut never = HashSet::new();
        let mut defined = HashSet::new();
        let mut dependencies: HashMap<String, Vec<String>> = HashMap::new();
        for file in list_files(&in_mod(&["common", "technologies"])) {
            let Ok(root) = parse(&file, None) else {
                continue;
            };
            for tech in &root.get_block("technologies").nodes {
                let Some(b) = tech.as_block() else { continue };
                defined.insert(tech.key.clone());
                if let Some(y) = b.get("start_year").and_then(|y| y.parse::<f64>().ok()) {
                    start_year.insert(tech.key.clone(), y);
                }
                let deps: Vec<String> = b
                    .get_block("dependencies")
                    .keys()
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                if !deps.is_empty() {
                    dependencies.insert(tech.key.clone(), deps);
                }
                let allow = b.get_block("allow");
                if allow.nodes.len() == 1 && allow.get("always") == Some("no") {
                    never.insert(tech.key.clone());
                }
            }
        }
        Self {
            techs,
            active,
            parents,
            dependencies,
            start_year,
            never,
            given_later: given_later(&given),
            held_somewhere: starting_techs()
                .into_iter()
                .flat_map(|(_, techs)| techs)
                .chain(given.keys().cloned())
                .collect(),
            given,
            defined,
        }
    }

    /// Whether a nation can gain the tech during the game: something gives it after the start,
    /// or it can be researched from the techs nations start with or are given. A tech nations
    /// only start with can't be gained, so lacking it never changes. Researching is worked out
    /// from every nation's techs at once, so it errs towards saying yes.
    pub fn can_gain(&self, tech: &str) -> bool {
        if self.given_later.contains(tech) {
            return true;
        }
        if !self.defined.contains(tech) {
            return false;
        }
        let mut known = self.held_somewhere.clone();
        known.remove(tech);
        self.path(tech, &known, &mut HashMap::new(), 0).is_some()
    }

    /// The extra research cost, as a fraction, of a tech from `start_year` researched in
    /// `year`: 1.2 is +120%. The rate per year is the defines' `BASE_YEAR_AHEAD_PENALTY_FACTOR`.
    pub fn ahead(&self, start_year: f64, year: f64) -> f64 {
        (start_year - year).max(0.0)
            * crate::defines::Defines::get().num("NTechnology.BASE_YEAR_AHEAD_PENALTY_FACTOR")
    }

    /// The fewest techs to research, in order, to get `tech` from the ones held. None when it
    /// can't be researched from them.
    fn path(
        &self,
        tech: &str,
        known: &HashSet<String>,
        memo: &mut HashMap<String, Option<Vec<String>>>,
        depth: usize,
    ) -> Option<Vec<String>> {
        if known.contains(tech) {
            return Some(Vec::new());
        }
        if self.never.contains(tech) || depth > 64 {
            return None;
        }
        if let Some(p) = memo.get(tech) {
            return p.clone();
        }
        // guards against loops while it's worked out.
        memo.insert(tech.to_string(), None);
        // one of the techs leading to it, and every dependency.
        let mut best = match self.parents.get(tech) {
            None => Some(Vec::new()),
            Some(ps) => ps
                .iter()
                .filter_map(|p| self.path(p, known, memo, depth + 1))
                .min_by_key(Vec::len),
        };
        for dep in self.dependencies.get(tech).into_iter().flatten() {
            let (Some(mut have), Some(more)) =
                (best.take(), self.path(dep, known, memo, depth + 1))
            else {
                best = None;
                break;
            };
            for t in more {
                if !have.contains(&t) {
                    have.push(t);
                }
            }
            best = Some(have);
        }
        let best = best.map(|mut p| {
            p.push(tech.to_string());
            p
        });
        memo.insert(tech.to_string(), best.clone());
        best
    }

    /// What a nation holding these techs has to research for the unit.
    pub fn research(&self, unit: &str, known: &HashSet<String>) -> Research {
        let wanted = self.techs_of(unit);
        if wanted.is_empty() {
            return if self.active.contains(unit) {
                Research::Have
            } else {
                Research::Never
            };
        }
        if wanted.iter().any(|t| known.contains(*t)) {
            return Research::Have;
        }
        let mut memo = HashMap::new();
        let best = wanted
            .iter()
            .filter_map(|t| self.path(t, known, &mut memo, 0))
            .min_by_key(Vec::len);
        match best {
            Some(p) => {
                let latest = p
                    .iter()
                    .filter_map(|t| self.start_year.get(t).copied())
                    .reduce(f64::max);
                Research::Path(p, latest)
            }
            None => {
                let mut files: Vec<String> = wanted
                    .iter()
                    .flat_map(|t| self.given.get(*t).cloned().unwrap_or_default())
                    .collect();
                files.sort();
                files.dedup();
                if files.is_empty() {
                    Research::Never
                } else {
                    Research::Given(files)
                }
            }
        }
    }

    /// Whether having `tech` means having researched one of `wanted`: it is one, or one is
    /// on its line of single prerequisites. A tech with two prerequisites stops the walk,
    /// as which of them it needs isn't checked.
    fn implies(&self, tech: &str, wanted: &[String]) -> bool {
        let mut at = tech.to_string();
        for _ in 0..64 {
            if wanted.contains(&at) {
                return true;
            }
            match self.parents.get(&at).map(Vec::as_slice) {
                Some([one]) => at = one.clone(),
                _ => return false,
            }
        }
        false
    }

    /// Whether these techs, all of which a template has, already cover the unit.
    pub fn covered(&self, unit: &str, known: &[String]) -> bool {
        let wanted = self.techs_of(unit);
        if wanted.is_empty() {
            return true;
        }
        let wanted: Vec<String> = wanted.into_iter().map(str::to_string).collect();
        known.iter().any(|k| self.implies(k, &wanted))
    }

    /// What a template with this unit needs: `has_tech`, or an OR when several techs unlock it.
    /// None when every nation has it from the start, or nothing unlocks it.
    pub fn condition(&self, unit: &str) -> Option<Node> {
        if self.active.contains(unit) {
            return None;
        }
        let techs = self.techs.get(unit)?;
        if techs.len() == 1 {
            return Some(setting("has_tech", techs[0].clone()));
        }
        Some(setting_block(
            "OR",
            Block::new(
                techs
                    .iter()
                    .map(|t| setting("has_tech", t.clone()))
                    .collect(),
            ),
        ))
    }

    /// Whether a nation can meet `on` without being able to build the unit, as far as the
    /// solver can tell. A tech `on` names that only comes after the unit's tech counts as
    /// having it. A unit every nation in `starting` (their starting techs) can build counts as
    /// had, as the solver doesn't know what each nation starts with.
    pub fn can_lack(
        &self,
        unit: &str,
        on: &Condition,
        starting: &[&[String]],
        logic: &mut Logic,
    ) -> bool {
        let Some(node) = self.condition(unit) else {
            return false;
        };
        if starting.iter().all(|techs| self.covered(unit, techs)) {
            return false;
        }
        let needed = logic.condition(&node);
        let mut named = std::collections::BTreeSet::new();
        techs_named(on, &mut named);
        let mut facts = vec![on.clone(), not(&needed)];
        for tech in &named {
            if self.covered(unit, std::slice::from_ref(tech)) {
                facts.push(or(vec![not(&has_tech(tech)), needed.clone()]));
            }
        }
        let refs: Vec<&Condition> = facts.iter().collect();
        logic.possible(&refs)
    }

    /// The techs that unlock it, for messages: empty when it needs none.
    pub fn techs_of(&self, unit: &str) -> Vec<&str> {
        if self.active.contains(unit) {
            return Vec::new();
        }
        self.techs
            .get(unit)
            .map(|t| t.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

/// Every tech a `set_technology` gives, from focuses, events, decisions, effects, on_actions
/// and history, with the files that give it.
fn given_techs() -> HashMap<String, Vec<String>> {
    let block = regex::Regex::new(r"set_technology\s*=\s*\{([^{}]*)\}").unwrap();
    let key = regex::Regex::new(r"(\w+)\s*=").unwrap();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let roots = [
        "common/national_focus",
        "common/decisions",
        "common/scripted_effects",
        "common/on_actions",
        "events",
        "history/countries",
    ];
    for file in crate::files::mod_texts().iter() {
        if !roots.iter().any(|r| file.under(r)) {
            continue;
        }
        let name = file
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for b in block.captures_iter(&file.text) {
            for k in key.captures_iter(&b[1]) {
                let list = out.entry(k[1].to_string()).or_default();
                if !list.contains(&name) {
                    list.push(name.clone());
                }
            }
        }
    }
    out
}

/// The techs given after the start: by any file but a nation's history, or in a dated entry
/// of one.
fn given_later(given: &HashMap<String, Vec<String>>) -> HashSet<String> {
    let history: Vec<std::path::PathBuf> = list_files(&in_mod(&["history", "countries"]));
    let names: HashSet<String> = history
        .iter()
        .filter_map(|f| f.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    let mut out: HashSet<String> = given
        .iter()
        .filter(|(_, files)| files.iter().any(|f| !names.contains(f)))
        .map(|(tech, _)| tech.clone())
        .collect();
    for file in &history {
        let Ok(root) = parse(file, None) else {
            continue;
        };
        // a dated entry is a block keyed by its date, such as 2280.1.1
        for dated in root
            .nodes
            .iter()
            .filter(|n| n.key.starts_with(|c: char| c.is_ascii_digit()))
            .filter_map(|n| n.as_block())
        {
            for node in dated.walk() {
                if node.key == "set_technology" {
                    if let Some(b) = node.as_block() {
                        out.extend(b.keys().into_iter().map(str::to_string));
                    }
                }
            }
        }
    }
    out
}

/// Each nation's starting techs: the `set_technology` blocks at the top of its history file,
/// not those under a later date.
pub fn starting_techs() -> Vec<(String, HashSet<String>)> {
    let mut out = Vec::new();
    for file in list_files(&in_mod(&["history", "countries"])) {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tag: String = name.chars().take(3).collect();
        if tag.len() != 3 || !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let Ok(root) = parse(&file, None) else {
            continue;
        };
        let techs: HashSet<String> = root
            .all("set_technology")
            .filter_map(|n| n.as_block())
            .flat_map(|b| b.keys().into_iter().map(str::to_string).collect::<Vec<_>>())
            .collect();
        out.push((tag, techs));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tech_only_started_with_cant_be_gained() {
        // never researched (allow = { always = no }), and only the Crazy Horns start with it
        assert!(!Unlocks::get().can_gain("crazy_horns_fire_warriors"));
    }

    #[test]
    fn a_tech_behind_a_start_only_tech_can_still_be_researched() {
        // needs robot_command_equipment_tech_1, which no nation researches from nothing
        assert!(Unlocks::get().can_gain("advanced_cnc_focus_doctrine_3"));
    }

    #[test]
    fn a_tech_that_doesnt_exist_cant_be_gained() {
        assert!(!Unlocks::get().can_gain("not_a_tech_at_all"));
    }
}
