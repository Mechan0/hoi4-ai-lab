//! Works out what share of its army a nation wants in each role, and how much it wants each army type.
//!
//! Anything the mod's files can't settle, such as stockpiles or wars, is counted as "may change it".

use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};

use crate::access::Access;
use crate::config::Army;
use crate::files::{
    base_name, compare, focus_effects_generated_path, focus_effects_path, in_mod, list_files,
};
use crate::logic::{and, not, Condition, Logic};
use crate::pdx::{parse, parse_text, Block, Result};

pub fn script(key: &str, names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("{key} = {name}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn none(key: &str, names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!("NOT = {{\n{}\n}}", script(key, names))
    }
}

fn without(block: &Block, key: &str) -> Block {
    Block::new(
        block
            .nodes
            .iter()
            .filter(|n| n.key != key)
            .cloned()
            .collect(),
    )
}

fn flags_set_by(block: &Block) -> Vec<String> {
    block
        .all("set_country_flag")
        .filter_map(|n| n.as_text().map(str::to_string))
        .collect()
}

/// True when the facts leave no way for the condition to be false.
pub fn is_certain(logic: &Logic, facts: &Condition, condition: &Condition) -> bool {
    let neg = not(condition);
    !logic.possible(&[facts, &neg])
}

#[derive(Debug, Clone)]
pub struct Strategy {
    pub id: usize,
    pub name: String,
    pub kind: String,
    pub role: String,
    pub value: f64,
    pub allowed: Condition,
    pub enable: Condition,
    pub unsure: bool,
}

/// Every role_ratio and build_army strategy, whichever nation it is for.
pub fn read_strategies(logic: &mut Logic) -> Vec<Strategy> {
    let mut strategies = Vec::new();
    for file in list_files(&in_mod(&["common", "ai_strategy"])) {
        let Ok(parsed) = crate::pdx::parse_shared(&file) else {
            continue;
        };
        let fname = base_name(&file);
        for node in &parsed.nodes {
            let Some(block) = node.as_block() else {
                continue;
            };
            for strat in block.all("ai_strategy") {
                let Some(sb) = strat.as_block() else { continue };
                let kind = sb.get("type").unwrap_or("");
                let role = sb.get("id").unwrap_or("");
                if (kind != "role_ratio" && kind != "build_army") || role.starts_with("naval_") {
                    continue;
                }
                let id = strategies.len();
                strategies.push(Strategy {
                    id,
                    name: format!("{} ({fname})", node.key),
                    kind: kind.to_string(),
                    role: role.to_string(),
                    value: sb.get("value").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                    allowed: logic.conditions(&block.get_block("allowed")),
                    enable: logic.conditions(&block.get_block("enable")),
                    unsure: false,
                });
            }
        }
    }
    strategies
}

pub struct RatioResult {
    pub ratios: IndexMap<String, f64>,
    pub active: Vec<Strategy>,
    pub maybe: Vec<Strategy>,
}

/// Adds up the strategies that are certain to be on, and lists the ones that might be.
pub fn ratios_in(logic: &Logic, facts: &Condition, strategies: &[Strategy]) -> RatioResult {
    let mut ratios = IndexMap::new();
    let mut active = Vec::new();
    let mut maybe = Vec::new();
    for strategy in strategies {
        if !logic.possible(&[facts, &strategy.enable]) {
            continue;
        }
        if strategy.unsure || !is_certain(logic, facts, &strategy.enable) {
            maybe.push(strategy.clone());
            continue;
        }
        active.push(strategy.clone());
        if strategy.kind == "role_ratio" {
            *ratios.entry(strategy.role.clone()).or_insert(0.0) += strategy.value;
        }
    }
    RatioResult {
        ratios,
        active,
        maybe,
    }
}

/// Every if in the army type effects, where the scores are added up.
fn read_score_rules() -> Result<Vec<Block>> {
    let mut rules = Vec::new();
    for file in [focus_effects_path(), focus_effects_generated_path()] {
        let parsed = parse(&file, None)?;
        for node in parsed.walk() {
            if node.key == "if" {
                if let Some(b) = node.as_block() {
                    rules.push(b.clone());
                }
            }
        }
    }
    Ok(rules)
}

pub struct Scenario {
    pub name: String,
    pub ratios: IndexMap<String, f64>,
    pub active: Vec<Strategy>,
    pub maybe: Vec<Strategy>,
    /// What is known to be true in this scenario.
    pub facts: Condition,
}

pub struct ArmyScore {
    pub focus: String,
    pub low: f64,
    pub high: f64,
}

struct RecordRule {
    flags: Vec<String>,
    limit: Condition,
}

pub struct Outlook {
    pub scenarios: Vec<Scenario>,
    pub scores: Vec<ArmyScore>,
}

impl Outlook {
    pub fn build(access: &mut Access, armies: &[Army], tag: &str) -> Result<Self> {
        let strategies = read_strategies(&mut access.game.conflicts.logic);
        let records = Self::read_records(&mut access.game.conflicts.logic)?;
        let score_rules = read_score_rules()?;

        let mut score_limits = Vec::new();
        for rule in &score_rules {
            score_limits.push(
                access
                    .game
                    .conflicts
                    .logic
                    .conditions(&rule.get_block("limit")),
            );
        }

        let mut all_conds: Vec<&Condition> = Vec::new();
        for s in &strategies {
            all_conds.push(&s.allowed);
            all_conds.push(&s.enable);
        }
        for r in &records {
            all_conds.push(&r.limit);
        }
        for l in &score_limits {
            all_conds.push(l);
        }
        all_conds.extend(access.game.conflicts.logic.implied.values());
        let techs = Access::techs_in(&all_conds);

        let flags = Self::starting_flags(access, tag);
        let always_lines = Self::always_lines(&strategies, &flags, tag);
        let (start, recorded) =
            Self::at_start(access, armies, tag, &techs, &always_lines, &records);

        let mut ready = Vec::new();
        for s in &strategies {
            if access.game.conflicts.logic.possible(&[&start, &s.allowed]) {
                let mut cloned = s.clone();
                cloned.unsure = !is_certain(&access.game.conflicts.logic, &start, &s.allowed);
                ready.push(cloned);
            }
        }

        let later_none = Self::later(access, armies, tag, &techs, &always_lines, &recorded, None);
        let mut raw_scenarios = vec![
            ("start".to_string(), start),
            ("later".to_string(), later_none.clone()),
        ];
        for army in armies {
            let facts = Self::later(
                access,
                armies,
                tag,
                &techs,
                &always_lines,
                &recorded,
                Some(army),
            );
            if access.game.conflicts.logic.possible(&[&facts]) {
                raw_scenarios.push((army.focus.clone(), facts));
            }
        }

        let scenarios: Vec<Scenario> = raw_scenarios
            .into_iter()
            .map(|(name, facts)| {
                let res = ratios_in(&access.game.conflicts.logic, &facts, &ready);
                Scenario {
                    name,
                    ratios: res.ratios,
                    active: res.active,
                    maybe: res.maybe,
                    facts,
                }
            })
            .collect();

        let scores = Self::compute_army_scores(
            &mut access.game.conflicts.logic,
            armies,
            &score_rules,
            &later_none,
        );

        Ok(Self { scenarios, scores })
    }

    /// Each army type's lowest and highest score. It needs 20 to be picked.
    pub fn army_scores(&self) -> &[ArmyScore] {
        &self.scores
    }

    fn parse_conditions(logic: &mut Logic, tag: &str, lines: &[String]) -> Condition {
        let block = parse_text(&lines.join("\n"), tag, None).unwrap_or_default();
        logic.conditions(&block)
    }

    /// Flags from the country's history file, then the ones the mod adds on startup.
    fn starting_flags(access: &mut Access, tag: &str) -> IndexSet<String> {
        let mut flags = IndexSet::new();
        if let Some(file) = list_files(&in_mod(&["history", "countries"]))
            .into_iter()
            .find(|p| base_name(p).starts_with(tag))
        {
            let mut ignored = Vec::new();
            if let Ok(parsed) = parse(&file, Some(&mut ignored)) {
                flags.extend(flags_set_by(&parsed));
            }
        }
        let startup_file = in_mod(&["common", "on_actions", "doctrine_flags_startup.txt"]);
        let mut ignored = Vec::new();
        if let Ok(parsed) = parse(&startup_file, Some(&mut ignored)) {
            for node in parsed.walk() {
                if node.key != "every_country" {
                    continue;
                }
                let Some(block) = node.as_block() else {
                    continue;
                };
                let limit = access
                    .game
                    .conflicts
                    .logic
                    .conditions(&block.get_block("limit"));
                let mut has = Vec::new();
                let mut lacks = Vec::new();
                for flag in Access::flags_in(&[&limit]) {
                    if flags.contains(&flag) {
                        has.push(flag);
                    } else {
                        lacks.push(flag);
                    }
                }
                let facts = Self::parse_conditions(
                    &mut access.game.conflicts.logic,
                    tag,
                    &[
                        script("has_country_flag", &has),
                        none("has_country_flag", &lacks),
                    ],
                );
                if access.game.conflicts.logic.possible(&[&facts, &limit]) {
                    flags.extend(flags_set_by(block));
                }
            }
        }
        flags
    }

    fn always_lines(strategies: &[Strategy], flags: &IndexSet<String>, tag: &str) -> Vec<String> {
        let enables: Vec<&Condition> = strategies.iter().map(|s| &s.enable).collect();
        let doctrines: Vec<String> = Access::flags_in(&enables)
            .into_iter()
            .filter(|f| f.ends_with("_doctrine_ai") && !flags.contains(f))
            .collect();
        let flag_vec: Vec<String> = flags.iter().cloned().collect();
        vec![
            format!("tag = {tag}\noriginal_tag = {tag}\nis_ai = yes\nhas_war = no"),
            script("has_country_flag", &flag_vec),
            none("has_country_flag", &doctrines),
        ]
    }

    /// The flags ai_record_starting_army sets to remember what a nation started with.
    fn read_records(logic: &mut Logic) -> Result<Vec<RecordRule>> {
        let record = parse(&focus_effects_path(), None)?.get_block("ai_record_starting_army");
        let mut records = Vec::new();
        for node in record.all("if") {
            if let Some(b) = node.as_block() {
                records.push(RecordRule {
                    flags: flags_set_by(b),
                    limit: logic.conditions(&b.get_block("limit")),
                });
            }
        }
        Ok(records)
    }

    /// `always` holds what's true in every scenario: who the nation is and which doctrine it goes for.
    fn at_start(
        access: &mut Access,
        armies: &[Army],
        tag: &str,
        techs: &[String],
        always: &[String],
        records: &[RecordRule],
    ) -> (Condition, Vec<String>) {
        let start_techs = access.game.start.get(tag).cloned().unwrap_or_default();
        let factories = access.game.military_factories(tag);
        let divisions = access.game.conflicts.starting_divisions();

        let mut units = IndexSet::new();
        for div in divisions {
            if div.tag.as_deref() != Some(tag) {
                continue;
            }
            // every battalion in the nation's starting divisions, regiments first, then support.
            for part in ["regiments", "support"] {
                for u in div.division.get_block(part).keys() {
                    units.insert(u.to_string());
                }
            }
        }
        let unit_list: Vec<String> = units.iter().cloned().collect();
        let missing_units: Vec<String> = access
            .game
            .units
            .keys()
            .filter(|u| !units.contains(*u))
            .cloned()
            .collect();

        let has_techs: Vec<String> = techs
            .iter()
            .filter(|t| start_techs.contains(*t))
            .cloned()
            .collect();
        let lacks_techs: Vec<String> = techs
            .iter()
            .filter(|t| !start_techs.contains(*t))
            .cloned()
            .collect();
        let focus_flags: Vec<String> = armies
            .iter()
            .map(|a| format!("ai_army_focus_{}", a.focus))
            .collect();

        let mut known = always.to_vec();
        known.push(script("has_tech", &has_techs));
        known.push(none("has_tech", &lacks_techs));
        known.push(script("has_template_containing_unit", &unit_list));
        known.push(none("has_template_containing_unit", &missing_units));
        known.push(format!(
            "num_of_military_factories > {}\nnum_of_military_factories < {}",
            factories - 0.5,
            factories + 0.5
        ));
        known.push("date < 2275.1.2\nsurrender_progress < 0.01".to_string());
        known.push(none("has_country_flag", &focus_flags));

        let base_cond = Self::parse_conditions(&mut access.game.conflicts.logic, tag, &known);
        let mut yes = Vec::new();
        let mut no = Vec::new();
        for r in records {
            if is_certain(&access.game.conflicts.logic, &base_cond, &r.limit) {
                yes.extend(r.flags.iter().cloned());
            } else if !access
                .game
                .conflicts
                .logic
                .possible(&[&base_cond, &r.limit])
            {
                no.extend(r.flags.iter().cloned());
            }
        }
        let recorded = vec![
            script("has_country_flag", &yes),
            none("has_country_flag", &no),
        ];
        known.extend(recorded.iter().cloned());
        let full = Self::parse_conditions(&mut access.game.conflicts.logic, tag, &known);
        (full, recorded)
    }

    /// Assumes everything the nation can research is researched, except doctrines, which it picks
    /// between.
    fn later(
        access: &mut Access,
        armies: &[Army],
        tag: &str,
        techs: &[String],
        always: &[String],
        recorded: &[String],
        army: Option<&Army>,
    ) -> Condition {
        let start = access.game.start.get(tag).cloned().unwrap_or_default();
        let reachable: HashSet<String> =
            access.game.reachable.get(tag).cloned().unwrap_or_default();
        let is_doctrine = |t: &str| {
            access.game.techs.get(t).and_then(|b| b.get("doctrine")) == Some("yes")
                && !start.contains(t)
        };
        let others: Vec<String> = armies
            .iter()
            .filter(|item| army.map(|a| a.focus != item.focus).unwrap_or(true))
            .map(|item| format!("ai_army_focus_{}", item.focus))
            .collect();
        let researched: Vec<String> = techs
            .iter()
            .filter(|t| reachable.contains(*t) && !is_doctrine(t))
            .cloned()
            .collect();
        let mut never = Vec::new();
        for t in techs {
            if !access.can_ever_have(t, tag) {
                never.push(t.clone());
            }
        }

        let mut lines = always.to_vec();
        lines.extend(recorded.iter().cloned());
        lines.push("date > 2285.1.1".to_string());
        lines.push(script("has_tech", &researched));
        lines.push(none("has_tech", &never));
        if let Some(a) = army {
            lines.push(format!("has_country_flag = ai_army_focus_{}", a.focus));
        }
        lines.push(none("has_country_flag", &others));
        Self::parse_conditions(&mut access.game.conflicts.logic, tag, &lines)
    }

    fn compute_army_scores(
        logic: &mut Logic,
        armies: &[Army],
        rules: &[Block],
        facts: &Condition,
    ) -> Vec<ArmyScore> {
        let mut scores = Vec::new();
        for army in armies {
            let variable = format!("ai_focus_{}_temp", army.focus);
            let mut rule: Option<&Block> = None;
            let mut extras: Vec<&Block> = Vec::new();
            for block in rules {
                if block
                    .get_block("limit")
                    .get(&format!("ai_can_focus_{}", army.focus))
                    != Some("yes")
                {
                    continue;
                }
                if rule.is_none()
                    && block
                        .all("set_temp_variable")
                        .any(|n| n.as_block().and_then(|b| b.get(&variable)).is_some())
                {
                    rule = Some(block);
                } else if rule.is_some()
                    && block
                        .all("add_to_temp_variable")
                        .any(|n| n.as_block().and_then(|b| b.get(&variable)).is_some())
                {
                    extras.push(block);
                }
            }
            let Some(rule) = rule else { continue };
            let limit = logic.conditions(&rule.get_block("limit"));
            if !logic.possible(&[facts, &limit]) {
                continue;
            }
            let (low, high) = Self::score_of(logic, rule, &variable, facts, &extras);
            scores.push(ArmyScore {
                focus: army.focus.clone(),
                low,
                high,
            });
        }
        scores.sort_by(|a, b| {
            b.high
                .total_cmp(&a.high)
                .then_with(|| compare(&a.focus, &b.focus))
        });
        scores
    }

    fn score_of(
        logic: &mut Logic,
        rule: &Block,
        variable: &str,
        facts: &Condition,
        extras: &[&Block],
    ) -> (f64, f64) {
        let mut low = 0.0;
        let mut high = 0.0;

        let amount_of = |block: &Block, text: &str| -> (f64, f64) {
            if let Some(limits) = block
                .all("clamp_temp_variable")
                .find_map(|n| n.as_block().filter(|b| b.get("var") == Some(text)))
            {
                let min = limits
                    .get("min")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                let max = limits
                    .get("max")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                (min, max)
            } else {
                let n = text.parse().unwrap_or(0.0);
                (n, n)
            }
        };

        let mut apply = |block: &Block, certain: bool| {
            for node in &block.nodes {
                let Some(text) = node.as_block().and_then(|b| b.get(variable)) else {
                    continue;
                };
                let sign = if node.key == "subtract_from_temp_variable" {
                    -1.0
                } else {
                    1.0
                };
                let (min, max) = amount_of(block, text);
                let (a, b) = (sign * min, sign * max);
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                low += if certain { lo } else { lo.min(0.0) };
                high += if certain { hi } else { hi.max(0.0) };
            }
        };

        apply(rule, true);
        let allowed = and(vec![
            facts.clone(),
            logic.conditions(&rule.get_block("limit")),
        ]);
        for node in rule.all("if") {
            if let Some(b) = node.as_block() {
                let limit = logic.conditions(&b.get_block("limit"));
                if logic.possible(&[&allowed, &limit]) {
                    let certain = is_certain(logic, &allowed, &limit);
                    apply(&without(b, "limit"), certain);
                }
            }
        }
        for extra in extras {
            let limit = logic.conditions(&extra.get_block("limit"));
            if logic.possible(&[facts, &limit]) {
                let certain = is_certain(logic, facts, &limit);
                apply(&without(extra, "limit"), certain);
            }
        }
        (low, high)
    }
}
