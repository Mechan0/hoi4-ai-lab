//! Focus rewards and possible event paths around observed construction.
use crate::{
    files::{in_mod, list_all_files},
    pdx::{parse_shared, Block},
    save::SavedNation,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Effects {
    direct: Vec<Grant>,
    definitions: usize,
    buildings: BTreeSet<String>,
    events: BTreeSet<String>,
    calls: BTreeSet<String>,
}
struct Grant {
    scope: String,
    kind: String,
    count: usize,
    instant: bool,
    conditional: bool,
}
impl Grant {
    fn collect(b: &Block, scope: &str, conditional: bool, out: &mut Vec<Self>) {
        for node in &b.nodes {
            let key = node.key.as_str();
            if key == "add_extra_state_shared_building_slots" {
                if let Some(count) = node.as_text().and_then(|x| x.parse().ok()) {
                    out.push(Self {
                        scope: scope.into(),
                        kind: "slots".into(),
                        count,
                        instant: true,
                        conditional,
                    });
                }
                continue;
            }
            let Some(inner) = node.as_block() else {
                continue;
            };
            if key == "add_building_construction" {
                if let (Some(kind), Some(count)) = (
                    inner.get("type"),
                    inner.get("level").and_then(|x| x.parse().ok()),
                ) {
                    if matches!(
                        kind,
                        "industrial_complex" | "arms_factory" | "infrastructure"
                    ) {
                        out.push(Self {
                            scope: scope.into(),
                            kind: kind.to_owned(),
                            count,
                            instant: inner.get("instant_build") == Some("yes"),
                            conditional,
                        });
                    }
                }
                continue;
            }
            if matches!(key, "limit" | "trigger" | "ai_chance") {
                continue;
            }
            let state = key.parse::<u32>().is_ok()
                || matches!(
                    key,
                    "random_owned_state" | "capital_scope" | "capital_state"
                );
            Self::collect(
                inner,
                if state { key } else { scope },
                conditional || (!state && key != "hidden_effect"),
                out,
            );
        }
    }
    fn eligible(&self, n: &SavedNation) -> bool {
        self.instant
            && !self.conditional
            && (self.scope == "random_owned_state"
                || self.scope == "capital_scope"
                || self.scope == "capital_state"
                || self
                    .scope
                    .parse::<u32>()
                    .ok()
                    .is_some_and(|s| n.economy.assets.by_state.contains_key(&s)))
    }
}
impl Effects {
    fn scan(&mut self, b: &Block) {
        for n in &b.nodes {
            let sub = n.as_block();
            match n.key.as_str() {
                "add_building_construction" | "add_building_construction_in_province" => {
                    if let Some(kind) = sub.and_then(|s| s.get("type")) {
                        self.buildings.insert(kind.to_string());
                    }
                }
                "country_event" | "news_event" | "state_event" => {
                    if let Some(id) = n.as_text().or_else(|| sub.and_then(|s| s.get("id"))) {
                        self.events.insert(id.to_string());
                    }
                }
                _ => {
                    self.calls.insert(n.key.clone());
                }
            }
            if let Some(inner) = sub {
                self.scan(inner)
            }
        }
    }
}

#[derive(Default)]
pub struct Catalog {
    entries: BTreeMap<String, Effects>,
    pub skipped: usize,
}
impl Catalog {
    pub fn load() -> Self {
        let mut out = Self::default();
        for folder in ["common/scripted_effects", "events", "common/national_focus"] {
            for path in list_all_files(&in_mod(&[folder])) {
                let Ok(root) = parse_shared(&path) else {
                    out.skipped += 1;
                    continue;
                };
                if folder == "common/national_focus" {
                    out.focuses(&root);
                    continue;
                }
                for node in &root.nodes {
                    let Some(b) = node.as_block() else { continue };
                    if folder == "events" {
                        if let Some(id) = b.get("id") {
                            out.entries
                                .entry(format!("event:{id}"))
                                .or_default()
                                .scan(b)
                        }
                    } else {
                        out.entries
                            .entry(format!("call:{}", node.key))
                            .or_default()
                            .scan(b)
                    }
                }
            }
        }
        out
    }
    fn focuses(&mut self, b: &Block) {
        for n in &b.nodes {
            let Some(sub) = n.as_block() else { continue };
            if n.key == "focus_tree" {
                self.focuses(sub)
            } else if matches!(n.key.as_str(), "focus" | "shared_focus" | "joint_focus") {
                if let Some(id) = sub.get("id") {
                    let e = self.entries.entry(format!("focus:{id}")).or_default();
                    e.definitions += 1;
                    if let Some(reward) = sub.get_block_ref("completion_reward") {
                        Grant::collect(reward, "root", false, &mut e.direct);
                        e.scan(reward)
                    }
                }
            }
        }
    }
    fn trace(&self, id: &str) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut pending = vec![format!("focus:{id}")];
        let mut seen = BTreeSet::new();
        let mut buildings = BTreeSet::new();
        let mut events = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(e) = self.entries.get(&key) {
                buildings.extend(e.buildings.iter().cloned());
                events.extend(e.events.iter().cloned());
                pending.extend(e.events.iter().map(|x| format!("event:{x}")));
                pending.extend(
                    e.calls
                        .iter()
                        .map(|x| format!("call:{x}"))
                        .filter(|x| self.entries.contains_key(x)),
                );
            }
        }
        (buildings, events)
    }
}

#[derive(Default)]
pub struct Context {
    last: Option<(BTreeSet<String>, Vec<String>, BTreeSet<String>)>,
    linked: BTreeSet<String>,
    pub additions: [usize; 2],
    pub months: [usize; 5],
    pub log: Vec<String>,
}
impl Context {
    pub fn update(&mut self, cat: &Catalog, n: &SavedNation, date: &str, days: i64) -> usize {
        let e = &n.economy;
        let focus = e.completed.clone();
        let mut pending = e.pending.clone();
        pending.sort();
        let ideas = n.ideas.iter().cloned().collect();
        let old = self.last.replace((focus, pending, ideas));
        let (current, events, now) = self.last.as_ref().unwrap();
        self.additions = [0; 2];
        let mut changed = false;
        let mut grant = false;
        let mut notes = Vec::new();
        for f in current {
            if old.as_ref().is_some_and(|x| x.0.contains(f)) {
                continue;
            }
            changed = true;
            let (buildings, paths) = cat.trace(f);
            grant |= buildings.iter().any(|b| {
                matches!(
                    b.as_str(),
                    "industrial_complex" | "arms_factory" | "infrastructure"
                )
            });
            self.linked.extend(paths.iter().cloned());
            let known = cat.entries.contains_key(&format!("focus:{f}"));
            let mut note = f.clone();
            if let Some(entry) = cat.entries.get(&format!("focus:{f}")) {
                for g in &entry.direct {
                    let eligible = g.eligible(n) && entry.definitions == 1;
                    let mode = if g.conditional {
                        "branch"
                    } else if !g.instant {
                        "queued"
                    } else if !eligible {
                        "unresolved"
                    } else {
                        "instant scenario"
                    };
                    note.push_str(&format!(" [{} {} x{} {mode}]", g.scope, g.kind, g.count));
                    if eligible && old.is_some() && (28..=31).contains(&days) {
                        match g.kind.as_str() {
                            "industrial_complex" => self.additions[0] += g.count,
                            "arms_factory" => self.additions[1] += g.count,
                            _ => {}
                        }
                    }
                }
            }
            if !known {
                note.push_str(" [unresolved]")
            }
            if !buildings.is_empty() {
                note.push_str(&format!(" possible {:?}", buildings))
            }
            if !paths.is_empty() {
                note.push_str(&format!(" events {}", paths.len()))
            }
            notes.push(note);
        }
        let Some((before, queue, previous)) = old else {
            return 0;
        };
        if !(28..=31).contains(&days) {
            return 0;
        }
        let event = queue != *events;
        let linked: Vec<_> = queue
            .iter()
            .chain(events)
            .filter(|id| self.linked.contains(*id))
            .collect();
        let group = if grant {
            4
        } else if changed || !before.is_subset(current) {
            1
        } else if event || !linked.is_empty() {
            2
        } else if previous != *now {
            3
        } else {
            0
        };
        self.months[group] += 1;
        if changed || (!linked.is_empty() && event) {
            self.log.push(format!(
                "{date} {} linked pending {:?}",
                notes.join(", "),
                linked.into_iter().collect::<BTreeSet<_>>()
            ));
        }
        group
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_rewards_keep_scope_quantity_and_conditions() {
        let b=crate::pdx::parse_text("253 = { add_extra_state_shared_building_slots = 3 add_building_construction = { type = industrial_complex level = 2 } } if = { random_owned_state = { add_building_construction = { type = arms_factory level = 1 instant_build = yes } } }","test",None).unwrap();
        let mut grants = vec![];
        Grant::collect(&b, "root", false, &mut grants);
        assert_eq!(grants.len(), 3);
        assert_eq!(grants[0].count, 3);
        assert_eq!(grants[1].scope, "253");
        assert!(!grants[1].instant);
        assert!(grants[2].instant && grants[2].conditional);
    }
    #[test]
    fn follows_nested_events_once() {
        let mut c = Catalog::default();
        c.entries
            .entry("focus:f".into())
            .or_default()
            .events
            .insert("x".into());
        let x = c.entries.entry("event:x".into()).or_default();
        x.calls.insert("grant".into());
        x.events.insert("x".into());
        c.entries
            .entry("call:grant".into())
            .or_default()
            .buildings
            .insert("arms_factory".into());
        let (b, e) = c.trace("f");
        assert!(b.contains("arms_factory"));
        assert_eq!(e.len(), 1);
    }
}
