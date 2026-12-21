//! Explains, step by step, why the AI will or will not build something.

use std::collections::{BTreeSet, HashSet};
use std::fs;

use indexmap::{IndexMap, IndexSet};

use crate::access::{describe_access, Access, UnitAccess, When};
use crate::config::{Army, Config};
use crate::conflicts::{overlaps, Conflicts, TargetId};
use crate::files::{base_name, in_mod, list_files};
use crate::game::Game;
use crate::logic::{has_flag, is_nation};
use crate::pdx::{Failure, Result};

const SHOWN: usize = 12;

/// Joins items, cutting long lists short.
fn listed(items: &[String], if_empty: &str, limit: usize) -> String {
    if items.is_empty() {
        return if_empty.to_string();
    }
    let more = if items.len() > limit {
        format!(" and {} more", items.len() - limit)
    } else {
        String::new()
    };
    format!("{}{more}", items[..items.len().min(limit)].join(", "))
}

/// Every role, and whether any strategy asks for it.
fn overview(game: &Game, armies: &[Army]) -> Vec<String> {
    let mut groups_by_role: IndexMap<String, Vec<usize>> = IndexMap::new();
    for (gi, group) in game.conflicts.groups.iter().enumerate() {
        for role in &group.roles {
            groups_by_role.entry(role.clone()).or_default().push(gi);
        }
    }

    let mut roles: Vec<String> = groups_by_role.keys().cloned().collect();
    roles.sort();

    let mut role_lines = Vec::new();
    for role in &roles {
        let g_indices = &groups_by_role[role];
        let mut count = 0;
        // roles that share a template group with this one and are asked for themselves.
        let mut others = IndexSet::new();
        for &gi in g_indices {
            let group = &game.conflicts.groups[gi];
            count += group.targets.len();
            for other in &group.roles {
                if !game.requests_for(other).is_empty() {
                    others.insert(other.clone());
                }
            }
        }
        let asked = game.requests_for(role).len();
        let note = if asked > 0 {
            format!("asked for by {asked} strategies")
        } else if g_indices
            .iter()
            .all(|&gi| overlaps(&game.conflicts.groups[gi].roles, &others))
        {
            let mut through: Vec<String> = others.into_iter().collect();
            through.sort();
            format!("asked for through {}", listed(&through, "", SHOWN))
        } else {
            "nothing asks for it".to_string()
        };
        role_lines.push(format!("  {role}: {count} templates, {note}"));
    }

    let focuses: Vec<String> = armies.iter().map(|a| a.focus.clone()).collect();
    let mut out = vec![
        "How the AI builds a division. Every step has to work:".to_string(),
        String::new(),
        "  1. Tech      unlocks the battalion".to_string(),
        "  2. Template  says which battalions to put together, for one role".to_string(),
        "  3. Role      is what AI strategies ask for, such as infantry or tank".to_string(),
        "  4. Strategy  asks for a share of the army to be that role".to_string(),
        "  5. Equipment is produced so the division can be trained".to_string(),
        String::new(),
        "Army types are different: they convert the infantry role, so they need no new role or request.".to_string(),
        format!("  {}", listed(&focuses, "", SHOWN)),
        String::new(),
        "Roles:".to_string(),
    ];
    out.extend(role_lines);
    out.push(String::new());
    out.push(
        "Run \"explain\" with a battalion, army type or template name to see its steps."
            .to_string(),
    );
    out
}

/// Accepts an army type, battalion or template name.
fn find_unit(game: &Game, armies: &[Army], name: &str) -> Result<String> {
    if let Some(army) = armies.iter().find(|a| a.focus == name) {
        return Ok(army.unit.clone());
    }
    if game.units.contains_key(name) {
        return Ok(name.to_string());
    }
    for tid in game.conflicts.all_target_ids() {
        let t = game.conflicts.target(tid);
        if t.name == name {
            if let Some(main) = t.main_unit() {
                return Ok(main.to_string());
            }
        }
    }
    Err(Failure(format!(
        "{name} is not a battalion, army type or AI template"
    )))
}

struct Explanation {
    access: Access,
    unit: String,
    army: Option<Army>,
    targets: Vec<TargetId>,
    start: Vec<String>,
    lines: Vec<String>,
    problems: usize,
}

impl Explanation {
    fn build(game: Game, armies: &[Army], name: &str) -> Result<Vec<String>> {
        let unit = find_unit(&game, armies, name)?;
        let army = armies.iter().find(|a| a.unit == unit).cloned();
        let targets: Vec<TargetId> = game
            .conflicts
            .all_target_ids()
            .into_iter()
            .filter(|&id| game.conflicts.target(id).main_unit() == Some(unit.as_str()))
            .collect();

        let mut exp = Self {
            access: Access::new(game),
            unit,
            army,
            targets,
            start: Vec::new(),
            lines: Vec::new(),
            problems: 0,
        };
        exp.explain_tech();
        exp.explain_templates();
        exp.explain_roles();
        exp.explain_equipment();
        exp.explain_conflicts();

        let summary = if exp.problems == 0 {
            "No problems found".to_string()
        } else {
            let noun = if exp.problems == 1 {
                "problem"
            } else {
                "problems"
            };
            format!("{} {noun}", exp.problems)
        };
        exp.lines.push(String::new());
        exp.lines.push(summary);
        Ok(exp.lines)
    }

    fn problem(&mut self, text: impl Into<String>) {
        self.problems += 1;
        self.lines.push(format!("   Broken, {}", text.into()));
    }

    fn explain_tech(&mut self) {
        let techs = self.access.game.techs_for(&self.unit).to_vec();
        let tags: Vec<String> = self.access.game.start.keys().cloned().collect();
        let total_nations = tags.len();

        let mut now_list = Vec::new();
        let mut research_list: Vec<(String, UnitAccess)> = Vec::new();
        let mut given_list: Vec<(String, UnitAccess)> = Vec::new();
        let mut unclear_list = Vec::new();
        let mut never_list = Vec::new();

        for tag in tags {
            let ans = self.access.unit(&self.unit, &tag);
            match ans.when {
                When::Now => now_list.push(tag),
                When::Research => research_list.push((tag, ans)),
                When::Given => given_list.push((tag, ans)),
                When::Unclear => unclear_list.push(tag),
                When::Never => never_list.push(tag),
            }
        }

        research_list.sort_by_key(|(_, a)| a.count.unwrap_or(0));
        let everyone_else =
            !never_list.is_empty() && never_list.len() == total_nations - now_list.len();
        let later_with_reason: Vec<String> = research_list
            .iter()
            .map(|(tag, ans)| format!("{tag} ({})", describe_access(ans)))
            .collect();
        let given_count = if !given_list.is_empty() {
            format!("{} nations", given_list.len())
        } else {
            "nobody".to_string()
        };

        self.lines.push(format!(
            "1. Tech: {} is unlocked by {}",
            self.unit,
            listed(&techs, "nothing, it is always available", SHOWN)
        ));
        self.lines.push(format!(
            "   Has it at the start: {}",
            listed(&now_list, "nobody", SHOWN)
        ));
        self.lines.push(format!(
            "   Can research it: {}",
            listed(&later_with_reason, "nobody else", SHOWN)
        ));
        self.lines
            .push(format!("   May be given it: {given_count}"));

        for (tag, ans) in given_list.iter().take(SHOWN) {
            self.lines
                .push(format!("     {tag}: {}", describe_access(ans)));
        }
        if given_list.len() > SHOWN {
            self.lines
                .push(format!("     and {} more", given_list.len() - SHOWN));
        }
        if !unclear_list.is_empty() {
            self.lines.push(format!(
                "   May get it from a decision any nation can take: {}",
                listed(&unclear_list, "", SHOWN)
            ));
        }
        let never_text = if everyone_else {
            "every other nation".to_string()
        } else {
            listed(&never_list, "nobody", SHOWN)
        };
        self.lines
            .push(format!("   Can never get it: {never_text}"));

        if never_list.len() == total_nations
            && !(!techs.is_empty() && !self.access.game.files_giving(&techs).is_empty())
        {
            self.problem("no nation can ever get this battalion");
        }
        self.start = now_list;
    }

    fn explain_templates(&mut self) {
        let count_str = if self.targets.is_empty() {
            "none".to_string()
        } else {
            self.targets.len().to_string()
        };
        self.lines
            .push(format!("2. Templates built around it: {count_str}"));
        if self.targets.is_empty() {
            self.problem("no AI template uses it as its main battalion");
        }

        let targets = self.targets.clone();
        let start = self.start.clone();
        for tid in targets {
            let tname = self.access.game.conflicts.target(tid).name.clone();
            let rname = self.access.game.conflicts.groups[tid.0].role_name();
            let gfile = self.access.game.conflicts.groups[tid.0].file.clone();
            let parts: Vec<String> = self
                .access
                .game
                .conflicts
                .target(tid)
                .units()
                .keys()
                .cloned()
                .collect();
            self.lines.push(format!("   {tname} ({rname}, {gfile})"));
            for part in parts {
                if !self.access.game.units.contains_key(&part) {
                    self.problem(format!("{part} is not a unit"));
                    continue;
                }
                let mut locked = Vec::new();
                for tag in &start {
                    if self.access.game.conflicts.groups[tid.0].allows(tag)
                        && self.access.unit(&part, tag).when == When::Never
                    {
                        locked.push(tag.clone());
                    }
                }
                if !locked.is_empty() {
                    self.lines.push(format!(
                        "     {part} can never be used by {}",
                        listed(&locked, "", SHOWN)
                    ));
                }
            }
        }
    }

    /// Army types convert infantry, so they don't need a strategy asking for them.
    fn explain_roles(&mut self) {
        self.lines.push("3. Role and 4. Strategy:".to_string());
        if let Some(ref army) = self.army {
            self.lines.push(format!(
                "   {} is an army type. It replaces normal infantry when ai_can_focus_{} allows it.",
                army.focus, army.focus
            ));
            let focus_flag = has_flag(&format!("ai_army_focus_{}", army.focus));
            let mut barred = Vec::new();
            for tag in self.access.game.start.keys() {
                if !self
                    .access
                    .game
                    .conflicts
                    .logic
                    .possible(&[&is_nation(tag), &focus_flag])
                {
                    barred.push(tag.clone());
                }
            }
            if !barred.is_empty() {
                self.lines.push(format!(
                    "   Its rules never allow: {}",
                    listed(&barred, "", 20)
                ));
            }
        }

        // nations that can build the battalion, and those a strategy also asks to.
        let mut served = HashSet::new();
        let mut able = BTreeSet::new();
        let groups: IndexSet<usize> = self.targets.iter().map(|&(gi, _)| gi).collect();
        let army_tpl_name = self
            .army
            .as_ref()
            .and_then(|a| a.template_file())
            .map(|p| base_name(&p));

        for gi in groups {
            let group = &self.access.game.conflicts.groups[gi];
            if army_tpl_name.as_deref() == Some(group.file.as_str()) {
                continue;
            }
            let mut asking = Vec::new();
            for tag in &self.start {
                if !group.allows(tag) {
                    continue;
                }
                able.insert(tag.clone());
                for role in &group.roles {
                    if self.access.game.asks_for(role, tag) {
                        asking.push(tag.clone());
                        served.insert(tag.clone());
                        break;
                    }
                }
            }
            self.lines.push(format!(
                "   {} role, from {}: asked for by {}",
                group.role_name(),
                group.name,
                listed(&asking, "nobody", SHOWN)
            ));
        }

        let silent: Vec<String> = able.into_iter().filter(|t| !served.contains(t)).collect();
        if silent.is_empty() {
            return;
        }
        if self.army.is_some() {
            self.lines.push(format!(
                "   No strategy asks for this in {}, so only the army type can give it to them.",
                listed(&silent, "", SHOWN)
            ));
        } else {
            let msg = format!(
                "{} can build {}, but no strategy asks them to. Add a role_ratio strategy for one of the roles above, or add an army type with \"new\"",
                listed(&silent, "", SHOWN),
                self.unit
            );
            self.problem(msg);
        }
    }

    fn explain_equipment(&mut self) {
        let equipment = self.access.game.equipment_of(&self.unit);
        let mut mentions = Vec::new();
        if let Some(ref eq) = equipment {
            for file in list_files(&in_mod(&["common", "ai_strategy"])) {
                if let Ok(bytes) = fs::read(&file) {
                    if crate::pdx::strip_comments(&String::from_utf8_lossy(&bytes)).contains(eq) {
                        mentions.push(base_name(&file));
                    }
                }
            }
        }
        mentions.sort();
        self.lines.push(format!(
            "5. Equipment: {}",
            equipment.as_deref().unwrap_or("none")
        ));
        self.lines.push(format!(
            "   Strategies that mention it: {}",
            listed(&mentions, "none, so it only gets default production", SHOWN)
        ));
    }

    fn explain_conflicts(&mut self) {
        let names: HashSet<String> = self
            .targets
            .iter()
            .map(|&id| self.access.game.conflicts.target(id).name.clone())
            .collect();
        let groups: HashSet<usize> = self.targets.iter().map(|&(gi, _)| gi).collect();
        self.lines.push("6. Conflicts:".to_string());
        let before = self.lines.len();

        for text in self.access.game.conflicts.unused_templates() {
            for name in &names {
                if text.contains(&format!(" {name} ")) {
                    self.problem(text);
                    break;
                }
            }
        }
        if !groups.is_empty() {
            for text in self.access.game.conflicts.shared_roles(Some(&groups)) {
                self.lines.push(format!("   {text}"));
            }
        }

        struct AlikeEntry {
            group: String,
            role: String,
            example: String,
            count: usize,
        }
        let mut alike_map: IndexMap<String, AlikeEntry> = IndexMap::new();
        let all_ids = self.access.game.conflicts.all_target_ids();
        for &tid in &self.targets {
            let t = self.access.game.conflicts.target(tid);
            let tg = &self.access.game.conflicts.groups[tid.0];
            for &oid in &all_ids {
                let o = self.access.game.conflicts.target(oid);
                let og = &self.access.game.conflicts.groups[oid.0];
                if overlaps(&tg.roles, &og.roles) {
                    continue;
                }
                if names.contains(&o.name) && t.name >= o.name {
                    continue;
                }
                if !self.access.game.conflicts.looks_like(tid, oid) {
                    continue;
                }
                let pair = format!("{} {}", tg.name, og.role_name());
                let entry = alike_map.entry(pair).or_insert_with(|| AlikeEntry {
                    group: tg.name.clone(),
                    role: og.role_name(),
                    example: format!("{} and {}", t.name, o.name),
                    count: 0,
                });
                entry.count += 1;
            }
        }
        for entry in alike_map.into_values() {
            self.lines.push(format!(
                "   {} has {} that look like {} templates, such as {}",
                entry.group, entry.count, entry.role, entry.example
            ));
        }
        if self.lines.len() == before {
            self.lines.push("   none".to_string());
        }
    }
}

pub fn explain(name: Option<&str>) -> Result<Vec<String>> {
    let config = Config::load()?;
    let game = Game::new(Conflicts::load(&config.focuses())?);
    match name {
        Some(n) if !n.is_empty() => Explanation::build(game, &config.armies, n),
        _ => Ok(overview(&game, &config.armies)),
    }
}
