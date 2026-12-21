//! Works out how, and how soon, each nation can get a unit.
//!
//! Follows the events and effects that focuses and decisions lead to. It can't tell who an
//! event is sent to, so a tech "given" to a nation means it may get it.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::{IndexMap, IndexSet};
use regex::Regex;

use crate::conflicts::TargetId;
use crate::files::{base_name, in_mod, list_all_files, list_files};
use crate::game::{techs_given_in, Game};
use crate::logic::{and, has_tech, is_nation, not, Condition};
use crate::pdx::{parse, Block};

const TAG_KEYS: &[&str] = &["tag", "original_tag"];
const DECISION_RULES: &[&str] = &["allowed", "available", "visible"];
const EVENT_TYPES: &[&str] = &[
    "country_event",
    "news_event",
    "state_event",
    "operative_leader_event",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum When {
    Now,
    Research,
    Given,
    /// From a decision that names no nation.
    Unclear,
    Never,
}

#[derive(Debug, Clone)]
pub struct UnitAccess {
    pub when: When,
    pub tech: Option<String>,
    pub count: Option<usize>,
    pub year: Option<u32>,
    pub from: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MissingUnit {
    pub unit: String,
    pub access: UnitAccess,
}

#[derive(Debug, Clone)]
pub struct NeverBuiltEntry {
    pub file: String,
    pub units: Vec<String>,
    pub targets: IndexSet<String>,
    pub tags: IndexSet<String>,
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Z][A-Z0-9]{2}$").unwrap())
}

fn tag_in_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Z][A-Z0-9]{2}").unwrap())
}

fn is_alnum_upper(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

fn tags_in_filename(name: &str) -> Vec<String> {
    let bytes = name.as_bytes();
    tag_in_name_re()
        .find_iter(name)
        .filter(|m| {
            let before_ok = m.start() == 0 || !is_alnum_upper(bytes[m.start() - 1]);
            let after_ok = m.end() == bytes.len() || !is_alnum_upper(bytes[m.end()]);
            before_ok && after_ok
        })
        .map(|m| m.as_str().to_string())
        .collect()
}

fn called_events(block: &Block) -> Vec<String> {
    let mut events = Vec::new();
    for node in block.walk() {
        if !EVENT_TYPES.contains(&node.key.as_str()) {
            continue;
        }
        let id = if let Some(b) = node.as_block() {
            b.get("id")
        } else {
            node.as_text()
        };
        if let Some(id) = id {
            events.push(id.to_string());
        }
    }
    events
}

fn mentioned_tags(block: &Block) -> Vec<String> {
    let mut tags = Vec::new();
    for node in block.walk() {
        if TAG_KEYS.contains(&node.key.as_str()) {
            if let Some(val) = node.as_text() {
                if tag_re().is_match(val) {
                    tags.push(val.to_string());
                }
            }
        }
    }
    tags
}

/// Nations named in a decision or category's allowed, available and visible blocks.
fn decision_tags(block: &Block) -> Vec<String> {
    let mut tags = Vec::new();
    for name in DECISION_RULES {
        tags.extend(mentioned_tags(&block.get_block(name)));
    }
    tags
}

/// Nations a focus or decision is for. Falls back to the tag in the file name.
fn tags_for(named: Vec<String>, file: &std::path::Path) -> HashSet<String> {
    if !named.is_empty() {
        named.into_iter().collect()
    } else {
        tags_in_filename(&base_name(file)).into_iter().collect()
    }
}

struct Source {
    id: String,
    label: String,
    techs: Vec<String>,
    calls: Vec<String>,
    keys: Vec<String>,
}

struct EntryPoint {
    tags: HashSet<String>,
    for_anyone: bool,
    source_id: String,
}

pub struct Access {
    pub game: Game,
    sources: IndexMap<String, Source>,
    entry_points: Vec<EntryPoint>,
    effects: HashSet<String>,
    unnamed: IndexMap<String, String>,
    gifts: HashMap<String, IndexMap<String, String>>,
    answers: HashMap<(String, String), UnitAccess>,
    possible: HashMap<String, HashSet<String>>,
    facts: HashMap<String, Condition>,
    rule_techs: Option<Vec<String>>,
}

impl Access {
    pub fn new(game: Game) -> Self {
        let mut access = Self {
            game,
            sources: IndexMap::new(),
            entry_points: Vec::new(),
            effects: HashSet::new(),
            unnamed: IndexMap::new(),
            gifts: HashMap::new(),
            answers: HashMap::new(),
            possible: HashMap::new(),
            facts: HashMap::new(),
            rule_techs: None,
        };
        access.add_effects();
        access.add_events();
        access.add_focuses();
        access.add_decisions();
        access.link_effects();
        let anyone: Vec<String> = access
            .entry_points
            .iter()
            .filter(|e| e.for_anyone)
            .map(|e| e.source_id.clone())
            .collect();
        access.unnamed = access.follow(&anyone);
        access
    }

    /// Remembers what a block gives and which events and effects it leads to.
    fn add(&mut self, id: String, label: String, block: &Block) -> String {
        let keys = block.walk().into_iter().map(|n| n.key.clone()).collect();
        let source = Source {
            id: id.clone(),
            label,
            techs: techs_given_in(block),
            calls: called_events(block),
            keys,
        };
        self.sources.insert(id.clone(), source);
        id
    }

    fn add_effects(&mut self) {
        for file in list_all_files(&in_mod(&["common", "scripted_effects"])) {
            let name = base_name(&file);
            // copy_tech gives techs another nation already has, which would make everything look
            // obtainable.
            if name.starts_with("copy_tech") {
                continue;
            }
            let mut ignored = Vec::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                for node in &parsed.nodes {
                    if let Some(block) = node.as_block() {
                        let id = self.add(
                            node.key.clone(),
                            format!("scripted effect {} ({name})", node.key),
                            block,
                        );
                        self.effects.insert(id);
                    }
                }
            }
        }
    }

    fn add_events(&mut self) {
        for file in list_all_files(&in_mod(&["events"])) {
            let name = base_name(&file);
            // only run when a player changes game rules or uses debug tools.
            if name.contains("game_rule") || name.contains("debug") {
                continue;
            }
            let mut ignored = Vec::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                for node in &parsed.nodes {
                    if !EVENT_TYPES.contains(&node.key.as_str()) {
                        continue;
                    }
                    let Some(block) = node.as_block() else {
                        continue;
                    };
                    let Some(id) = block.get("id") else {
                        continue;
                    };
                    let tags: HashSet<String> = mentioned_tags(&block.get_block("trigger"))
                        .into_iter()
                        .collect();
                    let sid = self.add(id.to_string(), format!("event {id} ({name})"), block);
                    self.entry_points.push(EntryPoint {
                        tags,
                        for_anyone: false,
                        source_id: sid,
                    });
                }
            }
        }
    }

    fn add_focuses(&mut self) {
        for file in list_all_files(&in_mod(&["common", "national_focus"])) {
            let name = base_name(&file);
            let mut ignored = Vec::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                for node in &parsed.nodes {
                    if node.key != "focus_tree" {
                        continue;
                    }
                    let Some(block) = node.as_block() else {
                        continue;
                    };
                    let tags = tags_for(mentioned_tags(&block.get_block("country")), &file);
                    for focus_node in block.all("focus") {
                        let Some(focus) = focus_node.as_block() else {
                            continue;
                        };
                        let id = focus.get("id").unwrap_or("");
                        let sid =
                            self.add(format!("focus {id}"), format!("focus {id} ({name})"), focus);
                        self.entry_points.push(EntryPoint {
                            tags: tags.clone(),
                            for_anyone: false,
                            source_id: sid,
                        });
                    }
                }
            }
        }
    }

    fn add_decisions(&mut self) {
        let mut categories: HashMap<String, Vec<String>> = HashMap::new();
        for file in list_files(&in_mod(&["common", "decisions", "categories"])) {
            let mut ignored = Vec::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                for node in &parsed.nodes {
                    if let Some(block) = node.as_block() {
                        categories.insert(node.key.clone(), decision_tags(block));
                    }
                }
            }
        }
        for file in list_files(&in_mod(&["common", "decisions"])) {
            let name = base_name(&file);
            if name.contains("game_rule") || name.contains("debug") {
                continue;
            }
            let mut ignored = Vec::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                for cat in &parsed.nodes {
                    let Some(cat_block) = cat.as_block() else {
                        continue;
                    };
                    let cat_tags = categories.get(&cat.key).cloned().unwrap_or_default();
                    for dec in &cat_block.nodes {
                        let Some(dec_block) = dec.as_block() else {
                            continue;
                        };
                        let mut named = decision_tags(dec_block);
                        named.extend(cat_tags.iter().cloned());
                        let tags = tags_for(named, &file);
                        let for_anyone = tags.is_empty();
                        let sid = self.add(
                            format!("decision {}", dec.key),
                            format!("decision {} ({name})", dec.key),
                            dec_block,
                        );
                        self.entry_points.push(EntryPoint {
                            tags,
                            for_anyone,
                            source_id: sid,
                        });
                    }
                }
            }
        }
    }

    /// Runs last, because effects can be used before they have been read.
    fn link_effects(&mut self) {
        for source in self.sources.values_mut() {
            for key in source.keys.drain(..) {
                if self.effects.contains(&key) {
                    source.calls.push(key);
                }
            }
        }
    }

    /// Techs a nation may be given, and where from.
    fn gifts_for(&mut self, tag: &str) -> IndexMap<String, String> {
        if let Some(cached) = self.gifts.get(tag) {
            return cached.clone();
        }
        let entries: Vec<String> = self
            .entry_points
            .iter()
            .filter(|e| e.tags.contains(tag))
            .map(|e| e.source_id.clone())
            .collect();
        let found = self.follow(&entries);
        self.gifts.insert(tag.to_string(), found.clone());
        found
    }

    /// Follows every event and effect these lead to, collecting the techs.
    fn follow(&self, entry_ids: &[String]) -> IndexMap<String, String> {
        let mut found = IndexMap::new();
        let mut seen = HashSet::new();
        let mut pending: Vec<(String, String)> = entry_ids
            .iter()
            .filter_map(|id| {
                self.sources
                    .get(id)
                    .map(|s| (s.id.clone(), s.label.clone()))
            })
            .collect();

        let mut idx = 0;
        while idx < pending.len() {
            let (sid, from) = pending[idx].clone();
            idx += 1;
            if !seen.insert(sid.clone()) {
                continue;
            }
            let Some(source) = self.sources.get(&sid) else {
                continue;
            };
            for tech in &source.techs {
                found.entry(tech.clone()).or_insert_with(|| from.clone());
            }
            for call in &source.calls {
                if self.sources.contains_key(call) {
                    pending.push((call.clone(), from.clone()));
                }
            }
        }
        found
    }

    fn year(&self, tech: &str) -> u32 {
        self.game
            .techs
            .get(tech)
            .and_then(|b| b.get("start_year"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    /// How many techs are left to research, and the latest start year among them.
    fn steps(
        &self,
        tech: &str,
        start: &HashSet<String>,
        reachable: &HashSet<String>,
    ) -> (usize, u32) {
        let mut needed: HashSet<String> = HashSet::new();
        let mut pending = vec![tech.to_string()];
        while let Some(name) = pending.pop() {
            if start.contains(&name) || needed.contains(&name) {
                continue;
            }
            if let Some(granter) = self
                .game
                .granted_by
                .get(&name)
                .and_then(|list| list.iter().find(|o| reachable.contains(*o)))
            {
                pending.push(granter.clone());
                continue;
            }
            needed.insert(name.clone());
            if let Some(tb) = self.game.techs.get(&name) {
                for dep in tb.all("dependencies") {
                    if let Some(b) = dep.as_block() {
                        pending.extend(b.keys().into_iter().map(str::to_string));
                    }
                }
            }
            let all_parents = self
                .game
                .parents
                .get(&name)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if all_parents
                .iter()
                .any(|p| start.contains(p) || needed.contains(p))
            {
                continue;
            }
            // every dependency is needed, but only one parent, so take the earliest parent unless
            // one is already on the way.
            let mut earliest: Option<&String> = None;
            for parent in all_parents {
                if !reachable.contains(parent) || needed.contains(parent) {
                    continue;
                }
                if earliest
                    .map(|e| self.year(parent) < self.year(e))
                    .unwrap_or(true)
                {
                    earliest = Some(parent);
                }
            }
            if let Some(e) = earliest {
                pending.push(e.clone());
            }
        }
        let latest = needed.iter().map(|n| self.year(n)).max().unwrap_or(0);
        (needed.len(), latest)
    }

    /// The tech among these with the fewest techs left to research, or None if none can be
    /// researched.
    fn quickest_research(
        &self,
        unlocked_by: &[String],
        start: &HashSet<String>,
        reachable: &HashSet<String>,
    ) -> Option<UnitAccess> {
        let mut quickest: Option<UnitAccess> = None;
        for tech in unlocked_by {
            if !reachable.contains(tech) {
                continue;
            }
            let (count, year) = self.steps(tech, start, reachable);
            let opt = UnitAccess {
                when: When::Research,
                tech: Some(tech.clone()),
                count: Some(count),
                year: Some(year),
                from: None,
            };
            if quickest
                .as_ref()
                .map(|q| count < q.count.unwrap_or(usize::MAX))
                .unwrap_or(true)
            {
                quickest = Some(opt);
            }
        }
        quickest
    }

    /// The first gift that alone, on top of the techs a nation has, leads to the tech.
    fn opener_for(
        &self,
        tech: &str,
        gifts: &IndexMap<String, String>,
        have: &HashSet<String>,
    ) -> Option<String> {
        for gift in gifts.keys() {
            if !have.contains(gift) {
                let iter = have
                    .iter()
                    .map(String::as_str)
                    .chain(std::iter::once(gift.as_str()));
                if self.game.reachable_from(iter).contains(tech) {
                    return Some(gift.clone());
                }
            }
        }
        None
    }

    pub fn unit(&mut self, unit: &str, tag: &str) -> UnitAccess {
        let key = (unit.to_string(), tag.to_string());
        if let Some(cached) = self.answers.get(&key) {
            return cached.clone();
        }
        let ans = self.find_unit(unit, tag);
        self.answers.insert(key, ans.clone());
        ans
    }

    /// Tries each way in order: has it, can research it, may be given it.
    fn find_unit(&mut self, unit: &str, tag: &str) -> UnitAccess {
        let unlocked_by = self.game.techs_for(unit).to_vec();
        let start_set: HashSet<String> = self
            .game
            .start
            .get(tag)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        if self.game.has_unit(unit, &start_set) {
            return UnitAccess {
                when: When::Now,
                tech: None,
                count: None,
                year: None,
                from: None,
            };
        }
        let reachable = self.game.reachable.get(tag).cloned().unwrap_or_default();
        if let Some(r) = self.quickest_research(&unlocked_by, &start_set, &reachable) {
            return r;
        }

        let gifts = self.gifts_for(tag);
        if let Some(direct) = unlocked_by.iter().find(|t| gifts.contains_key(*t)) {
            return UnitAccess {
                when: When::Given,
                tech: Some(direct.clone()),
                count: None,
                year: None,
                from: gifts.get(direct).cloned(),
            };
        }

        let with_gifts = self.game.reachable_from(
            start_set
                .iter()
                .map(String::as_str)
                .chain(gifts.keys().map(String::as_str)),
        );
        if let Some(tech) = unlocked_by.iter().find(|t| with_gifts.contains(*t)) {
            let opener = self.opener_for(tech, &gifts, &start_set);
            let from = opener
                .and_then(|o| gifts.get(&o).cloned())
                .unwrap_or_else(|| "several focuses, events or decisions together".to_string());
            return UnitAccess {
                when: When::Given,
                tech: Some(tech.clone()),
                count: None,
                year: None,
                from: Some(from),
            };
        }

        for name in &unlocked_by {
            if self.can_ever_have(name, tag) {
                return UnitAccess {
                    when: When::Unclear,
                    tech: Some(name.clone()),
                    count: None,
                    year: None,
                    from: self.unnamed.get(name).cloned(),
                };
            }
        }

        UnitAccess {
            when: When::Never,
            tech: unlocked_by.first().cloned(),
            count: None,
            year: None,
            from: None,
        }
    }

    /// Like findUnit, but from the techs a nation has now, such as in a save.
    pub fn unit_from(&mut self, unit: &str, tag: &str, techs: &HashSet<String>) -> UnitAccess {
        let unlocked_by = self.game.techs_for(unit).to_vec();
        if self.game.has_unit(unit, techs) {
            return UnitAccess {
                when: When::Now,
                tech: None,
                count: None,
                year: None,
                from: None,
            };
        }
        let reachable = self.game.reachable_from(techs.iter().map(String::as_str));
        if let Some(r) = self.quickest_research(&unlocked_by, techs, &reachable) {
            return r;
        }
        let gifts = self.gifts_for(tag);
        let with_gifts = self.game.reachable_from(
            techs
                .iter()
                .map(String::as_str)
                .chain(gifts.keys().map(String::as_str))
                .chain(self.unnamed.keys().map(String::as_str)),
        );
        if let Some(tech) = unlocked_by.iter().find(|t| with_gifts.contains(*t)) {
            let opener = self.opener_for(tech, &gifts, techs);
            return UnitAccess {
                when: When::Given,
                tech: Some(tech.clone()),
                count: None,
                year: None,
                from: opener.and_then(|o| gifts.get(&o).cloned()),
            };
        }
        UnitAccess {
            when: When::Never,
            tech: unlocked_by.first().cloned(),
            count: None,
            year: None,
            from: None,
        }
    }

    /// A template is only as available as its hardest unit to get.
    pub fn template(&mut self, tid: TargetId, tag: &str) -> (When, Vec<MissingUnit>) {
        let units: Vec<String> = self
            .game
            .conflicts
            .target(tid)
            .units()
            .keys()
            .cloned()
            .collect();
        let mut missing = Vec::new();
        let mut kinds = HashSet::new();
        for unit in units {
            let access = self.unit(&unit, tag);
            kinds.insert(access.when);
            if access.when != When::Now {
                missing.push(MissingUnit { unit, access });
            }
        }
        let when = [When::Never, When::Unclear, When::Given, When::Research]
            .into_iter()
            .find(|k| kinds.contains(k))
            .unwrap_or(When::Now);
        (when, missing)
    }

    /// Can the AI pick this template, given the techs the nation has or can never have?
    pub fn can_aim_for(&mut self, tid: TargetId, tag: &str) -> bool {
        let facts = and(vec![is_nation(tag), self.known_techs(tag)]);
        let group = &self.game.conflicts.groups[tid.0];
        let target = &group.targets[tid.1];
        if !self
            .game
            .conflicts
            .logic
            .possible(&[&facts, &group.nations, &target.enable])
        {
            return false;
        }
        let reached = group
            .targets
            .iter()
            .any(|o| o.replace_with.as_deref() == Some(target.name.as_str()));
        let rivals = if reached {
            Vec::new()
        } else {
            self.game.conflicts.rivals_of(tid, &[&facts])
        };
        let rivals_off: Vec<Condition> = rivals
            .iter()
            .map(|&r| not(&self.game.conflicts.target(r).enable))
            .collect();
        let group = &self.game.conflicts.groups[tid.0];
        let target = &group.targets[tid.1];
        let mut conds: Vec<&Condition> = vec![&facts, &group.nations, &target.enable];
        conds.extend(rivals_off.iter());
        self.game.conflicts.logic.possible(&conds)
    }

    pub fn can_ever_have(&mut self, tech: &str, tag: &str) -> bool {
        if !self.possible.contains_key(tag) {
            let gifts = self.gifts_for(tag);
            let start = self.game.start.get(tag).cloned().unwrap_or_default();
            let reach = self.game.reachable_from(
                start
                    .iter()
                    .map(String::as_str)
                    .chain(gifts.keys().map(String::as_str))
                    .chain(self.unnamed.keys().map(String::as_str)),
            );
            self.possible.insert(tag.to_string(), reach);
        }
        self.possible[tag].contains(tech)
    }

    /// Techs the nation starts with or can never have, as conditions.
    fn known_techs(&mut self, tag: &str) -> Condition {
        if let Some(cached) = self.facts.get(tag) {
            return cached.clone();
        }
        let rule_techs = self.techs_in_rules();
        let start = self.game.start.get(tag).cloned().unwrap_or_default();
        let mut known = Vec::new();
        for tech in rule_techs {
            if start.contains(&tech) {
                known.push(has_tech(&tech));
            } else if !self.can_ever_have(&tech, tag) {
                known.push(not(&has_tech(&tech)));
            }
        }
        let cond = and(known);
        self.facts.insert(tag.to_string(), cond.clone());
        cond
    }

    /// Only techs that templates check for, to keep the search small.
    fn techs_in_rules(&mut self) -> Vec<String> {
        if let Some(ref cached) = self.rule_techs {
            return cached.clone();
        }
        let mut conditions = Vec::new();
        for group in &self.game.conflicts.groups {
            conditions.push(&group.nations);
            for target in &group.targets {
                conditions.push(&target.enable);
            }
        }
        conditions.extend(self.game.conflicts.logic.implied.values());
        let found = Self::techs_in(&conditions);
        self.rule_techs = Some(found.clone());
        found
    }

    pub fn techs_in(conditions: &[&Condition]) -> Vec<String> {
        Self::values_in(conditions, "has_tech")
            .into_iter()
            .collect()
    }

    pub fn flags_in(conditions: &[&Condition]) -> IndexSet<String> {
        Self::values_in(conditions, "has_country_flag")
    }

    fn values_in(conditions: &[&Condition], key: &str) -> IndexSet<String> {
        let mut values = IndexSet::new();
        let mut pending: Vec<&Condition> = conditions.to_vec();
        while let Some(cond) = pending.pop() {
            match cond {
                Condition::And(parts) | Condition::Or(parts) => {
                    pending.extend(parts.iter());
                }
                Condition::Fact(f) => {
                    if f.key == key {
                        if let Some(ref v) = f.value {
                            values.insert(v.clone());
                        }
                    }
                }
            }
        }
        values
    }

    /// Templates nations can pick and are asked for, with units they can never get.
    pub fn never_built(&mut self) -> Vec<NeverBuiltEntry> {
        struct RawEntry {
            file: String,
            unit: String,
            targets: IndexSet<String>,
            tags: IndexSet<String>,
        }
        let tags: Vec<String> = self.game.start.keys().cloned().collect();
        let target_ids = self.game.conflicts.all_target_ids();
        let mut found: IndexMap<(String, String), RawEntry> = IndexMap::new();

        for tag in &tags {
            for &tid in &target_ids {
                if !self.game.conflicts.groups[tid.0].allows(tag) {
                    continue;
                }
                let (when, missing) = self.template(tid, tag);
                if when != When::Never {
                    continue;
                }
                let asked_for = self.game.conflicts.groups[tid.0]
                    .roles
                    .iter()
                    .any(|r| self.game.asks_for(r, tag));
                if !asked_for || !self.can_aim_for(tid, tag) {
                    continue;
                }
                let file = self.game.conflicts.groups[tid.0].file.clone();
                let tname = self.game.conflicts.target(tid).name.clone();
                for item in missing {
                    if item.access.when != When::Never {
                        continue;
                    }
                    let entry = found
                        .entry((file.clone(), item.unit.clone()))
                        .or_insert_with(|| RawEntry {
                            file: file.clone(),
                            unit: item.unit.clone(),
                            targets: IndexSet::new(),
                            tags: IndexSet::new(),
                        });
                    entry.targets.insert(tname.clone());
                    entry.tags.insert(tag.clone());
                }
            }
        }

        let mut merged: IndexMap<String, NeverBuiltEntry> = IndexMap::new();
        for raw in found.into_values() {
            let mut key_parts = vec![raw.file.clone()];
            key_parts.extend(raw.targets.iter().cloned());
            key_parts.extend(raw.tags.iter().cloned());
            let key = key_parts.join(" ");
            let entry = merged.entry(key).or_insert_with(|| NeverBuiltEntry {
                file: raw.file,
                units: Vec::new(),
                targets: raw.targets,
                tags: raw.tags,
            });
            entry.units.push(raw.unit);
        }
        let mut out: Vec<NeverBuiltEntry> = merged.into_values().collect();
        out.sort_by(|a, b| b.tags.len().cmp(&a.tags.len()));
        out
    }
}

pub fn describe_access(a: &UnitAccess) -> String {
    match a.when {
        When::Now => "has it at the start".to_string(),
        When::Research => {
            let count = a.count.unwrap_or(0);
            let techs = if count == 1 { "tech" } else { "techs" };
            let by_year = match a.year {
                Some(y) if y > 0 => format!(", {y}"),
                _ => String::new(),
            };
            format!("{count} {techs} away{by_year}")
        }
        When::Never => match &a.tech {
            Some(t) => format!("cannot get {t}"),
            None => "nothing unlocks it".to_string(),
        },
        When::Given | When::Unclear => a
            .from
            .clone()
            .unwrap_or_else(|| format!("needs {}", a.tech.as_deref().unwrap_or(""))),
    }
}
