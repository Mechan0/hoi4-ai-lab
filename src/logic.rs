//! Works out whether a set of script conditions can all be true at once.
//!
//! Conditions become and/or/not trees of facts, such as "has_tech = skater_tech".
//! Triggers it can't evaluate, such as stockpiles, are treated as possibly true or false.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::pdx::{Block, Node};
use crate::sat::{lit, negate, Lit, Solver};

/// Not conditions, so they are skipped.
const IGNORED: &[&str] = &[
    "set_temp_variable",
    "add_to_temp_variable",
    "subtract_from_temp_variable",
    "multiply_temp_variable",
    "divide_temp_variable",
    "clamp_temp_variable",
    "round_temp_variable",
    "custom_trigger_tooltip",
    "tooltip",
];
const TAG_KEYS: &[&str] = &["original_tag", "tag"];

#[derive(Debug, Clone, Hash)]
pub struct Fact {
    pub positive: bool,
    pub id: String,
    pub key: String,
    pub op: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Hash)]
pub enum Condition {
    And(Vec<Condition>),
    Or(Vec<Condition>),
    Fact(Fact),
}

pub fn and(parts: Vec<Condition>) -> Condition {
    Condition::And(parts)
}

pub fn or(parts: Vec<Condition>) -> Condition {
    Condition::Or(parts)
}

/// Pushes the NOT down to the facts, so only facts are ever negative.
pub fn not(condition: &Condition) -> Condition {
    match condition {
        Condition::Fact(f) => {
            let mut flipped = f.clone();
            flipped.positive = !flipped.positive;
            Condition::Fact(flipped)
        }
        Condition::And(parts) => Condition::Or(parts.iter().map(not).collect()),
        Condition::Or(parts) => Condition::And(parts.iter().map(not).collect()),
    }
}

fn describe(node: &Node) -> String {
    let op = node.op.as_deref().unwrap_or("");
    if let Some(block) = node.as_block() {
        let inside = block
            .nodes
            .iter()
            .map(describe)
            .collect::<Vec<_>>()
            .join(" ");
        format!("{} {op} {{ {inside} }}", node.key)
    } else {
        format!("{} {op} {}", node.key, node.as_text().unwrap_or(""))
    }
}

pub fn fact(key: &str, op: &str, value: Option<&str>, positive: bool) -> Condition {
    let id = format!("{key} {op} {}", value.unwrap_or("null"));
    Condition::Fact(Fact {
        positive,
        id,
        key: key.to_string(),
        op: op.to_string(),
        value: value.map(str::to_string),
    })
}

pub fn is_nation(tag: &str) -> Condition {
    fact("original_tag", "=", Some(tag), true)
}

pub fn has_tech(tech: &str) -> Condition {
    fact("has_tech", "=", Some(tech), true)
}

pub fn has_flag(flag: &str) -> Condition {
    fact("has_country_flag", "=", Some(flag), true)
}

/// The techs a condition names, wherever they sit in it.
pub fn techs_named(condition: &Condition, into: &mut std::collections::BTreeSet<String>) {
    match condition {
        Condition::Fact(f) => {
            if f.key == "has_tech" {
                if let Some(tech) = &f.value {
                    into.insert(tech.clone());
                }
            }
        }
        Condition::And(parts) | Condition::Or(parts) => {
            for part in parts {
                techs_named(part, into);
            }
        }
    }
}

fn num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^-?\d+(\.\d+)?$").unwrap())
}

fn date_num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d+(\.\d+){2,3}$").unwrap())
}

fn to_numbers(text: &str) -> Option<Vec<f64>> {
    if num_re().is_match(text) {
        return text.parse::<f64>().ok().map(|n| vec![n]);
    }
    if date_num_re().is_match(text) {
        return text.split('.').map(|p| p.parse::<f64>().ok()).collect();
    }
    None
}

fn compare_numbers(first: &[f64], second: &[f64]) -> Ordering {
    for (a, b) in first.iter().zip(second.iter()) {
        if a != b {
            return a.total_cmp(b);
        }
    }
    first.len().cmp(&second.len())
}

#[derive(Clone, Default)]
struct Bound {
    value: Vec<f64>,
    strict: bool,
}

#[derive(Clone, Default)]
struct Limit {
    low: Option<Bound>,
    high: Option<Bound>,
    not_equal: Vec<Vec<f64>>,
}

impl Limit {
    fn apply_low(&mut self, value: Vec<f64>, strict: bool) {
        let replace = match &self.low {
            None => true,
            Some(cur) => {
                let ord = compare_numbers(&value, &cur.value);
                ord == Ordering::Greater || (ord == Ordering::Equal && strict)
            }
        };
        if replace {
            self.low = Some(Bound { value, strict });
        }
    }

    fn apply_high(&mut self, value: Vec<f64>, strict: bool) {
        let replace = match &self.high {
            None => true,
            Some(cur) => {
                let ord = compare_numbers(&value, &cur.value);
                ord == Ordering::Less || (ord == Ordering::Equal && strict)
            }
        };
        if replace {
            self.high = Some(Bound { value, strict });
        }
    }

    fn valid(&self) -> bool {
        if let (Some(low), Some(high)) = (&self.low, &self.high) {
            let gap = compare_numbers(&low.value, &high.value);
            if gap == Ordering::Greater {
                return false;
            }
            if gap == Ordering::Equal {
                if low.strict || high.strict {
                    return false;
                }
                if self
                    .not_equal
                    .iter()
                    .any(|ne| compare_numbers(ne, &low.value) == Ordering::Equal)
                {
                    return false;
                }
            }
        }
        true
    }
}

fn is_numeric_op(op: &str) -> bool {
    matches!(op, "<" | ">" | "<=" | ">=" | "=" | "==" | "!=")
}

/// Tightens the range for a number or date (`<`, `>`, `<=`, `>=`, `=`, `==`, `!=`).
/// Returns false when nothing fits any more.
fn narrow(limits: &mut HashMap<String, Limit>, goal: &Fact, value: Vec<f64>) -> bool {
    let limit = limits.entry(goal.key.clone()).or_default();
    match (goal.op.as_str(), goal.positive) {
        (">", true) | ("<=", false) => limit.apply_low(value, true),
        (">=", true) | ("<", false) => limit.apply_low(value, false),
        ("<", true) | (">=", false) => limit.apply_high(value, true),
        ("<=", true) | (">", false) => limit.apply_high(value, false),
        ("=" | "==", true) | ("!=", false) => {
            limit.apply_low(value.clone(), false);
            limit.apply_high(value, false);
        }
        ("!=", true) | ("=" | "==", false) => {
            limit.not_equal.push(value);
        }
        _ => return true,
    }
    limit.valid()
}

/// Checks whether a variable-to-variable comparison (`left op right`, or its negation) can still
/// hold given the current numeric bounds on `left` and `right`.
fn var_cmp_possible(
    limits: &HashMap<String, Limit>,
    left: &str,
    op: &str,
    right: &str,
    positive: bool,
) -> bool {
    let l = limits.get(left);
    let r = limits.get(right);

    let can_lt = match (
        l.and_then(|x| x.low.as_ref()),
        r.and_then(|x| x.high.as_ref()),
    ) {
        (Some(l_low), Some(r_high)) => {
            compare_numbers(&l_low.value, &r_high.value) == Ordering::Less
        }
        _ => true,
    };
    let can_gt = match (
        l.and_then(|x| x.high.as_ref()),
        r.and_then(|x| x.low.as_ref()),
    ) {
        (Some(l_high), Some(r_low)) => {
            compare_numbers(&l_high.value, &r_low.value) == Ordering::Greater
        }
        _ => true,
    };
    let can_eq = {
        let mut ok = true;
        if let (Some(l_low), Some(r_high)) = (
            l.and_then(|x| x.low.as_ref()),
            r.and_then(|x| x.high.as_ref()),
        ) {
            let ord = compare_numbers(&l_low.value, &r_high.value);
            if ord == Ordering::Greater
                || (ord == Ordering::Equal && (l_low.strict || r_high.strict))
            {
                ok = false;
            }
        }
        if let (Some(r_low), Some(l_high)) = (
            r.and_then(|x| x.low.as_ref()),
            l.and_then(|x| x.high.as_ref()),
        ) {
            let ord = compare_numbers(&r_low.value, &l_high.value);
            if ord == Ordering::Greater
                || (ord == Ordering::Equal && (r_low.strict || l_high.strict))
            {
                ok = false;
            }
        }
        ok
    };

    match (op, positive) {
        ("<", true) | (">=", false) => can_lt,
        ("<=", true) | (">", false) => can_lt || can_eq,
        (">", true) | ("<=", false) => can_gt,
        (">=", true) | ("<", false) => can_gt || can_eq,
        ("=" | "==", true) | ("!=", false) => can_eq,
        ("!=", true) | ("=" | "==", false) => can_lt || can_gt,
        _ => true,
    }
}

/// Parses `check_variable = { ... }` in both forms HOI4 supports:
/// - Longhand: `check_variable = { var = foo value = 10 compare = less_than }` (or implicit `>=` when `compare` is omitted, or `foo = 10`)
/// - Shorthand: `check_variable = { num_battalions_with_type@power_armour < 1 }`
fn parse_check_variable(block: &Block) -> Option<Condition> {
    if block.nodes.is_empty() {
        return None;
    }
    let map_compare = |cmp: &str| -> Option<&'static str> {
        match cmp {
            "less_than" => Some("<"),
            "less_than_or_equals" => Some("<="),
            "greater_than" => Some(">"),
            "greater_than_or_equals" => Some(">="),
            "equals" => Some("="),
            "not_equals" => Some("!="),
            _ => None,
        }
    };

    if let Some(var_name) = block.get("var") {
        let val = block.get("value").unwrap_or("0");
        let op = match block.get("compare") {
            Some(c) => map_compare(c)?,
            // In HOI4 longhand `check_variable = { var = x value = y }`, omitting `compare` defaults to `greater_than_or_equals` (`>=`).
            None => ">=",
        };
        return Some(fact(var_name, op, Some(val), true));
    }

    // Longhand without `var =`: e.g. `check_variable = { my_var = 5 compare = less_than }`
    if let Some(cmp_str) = block.get("compare") {
        let op = map_compare(cmp_str)?;
        let other = block
            .nodes
            .iter()
            .find(|n| n.key != "compare" && !n.is_block())?;
        let val = other.as_text()?;
        return Some(fact(&other.key, op, Some(val), true));
    }

    // Shorthand: one or more direct comparisons (`a < 1`, `a > b`, `a = 0`)
    let mut parts = Vec::new();
    for child in &block.nodes {
        if child.is_block() {
            return None;
        }
        let op = child.op.as_deref()?;
        let val = child.as_text()?;
        let normalized_op = if op == "==" { "=" } else { op };
        if !is_numeric_op(normalized_op) {
            return None;
        }
        parts.push(fact(&child.key, normalized_op, Some(val), true));
    }
    match parts.len() {
        0 => None,
        1 => Some(parts.remove(0)),
        _ => Some(and(parts)),
    }
}

/// `exclusiveFlags` are groups of flags where a nation only ever has one.
pub struct Logic {
    pub triggers: HashMap<String, Block>,
    pub exclusive: HashMap<String, String>,
    pub implied: IndexMap<String, Condition>,
    known: HashMap<String, Condition>,
    /// Hash of `implied` and `exclusive`, which the encoding reads besides the conditions.
    salt: std::sync::OnceLock<u64>,
}

impl Logic {
    pub fn new(triggers: HashMap<String, Block>, exclusive_flags: &[Vec<String>]) -> Self {
        let mut exclusive = HashMap::new();
        for (index, group) in exclusive_flags.iter().enumerate() {
            for flag in group {
                // each flag maps to the name of its group, so two flags from one group can be told
                // apart from two unrelated ones.
                exclusive.insert(flag.clone(), format!("flags {index}"));
            }
        }
        Self {
            triggers,
            exclusive,
            implied: IndexMap::new(),
            known: HashMap::new(),
            salt: std::sync::OnceLock::new(),
        }
    }

    /// Everything in a block must be true. An `if` becomes "not its limit, or its contents".
    pub fn conditions(&mut self, block: &Block) -> Condition {
        let mut parts = Vec::new();
        let mut earlier: Vec<Condition> = Vec::new();

        for node in &block.nodes {
            if IGNORED.contains(&node.key.as_str()) || node.op.is_none() {
                continue;
            }
            if !node.is_block() || !matches!(node.key.as_str(), "if" | "else_if" | "else") {
                earlier.clear();
                parts.push(self.condition(node));
                continue;
            }
            if node.key == "if" {
                earlier.clear();
            }
            let inner = node.as_block().unwrap();
            let mut limit_nodes = Vec::new();
            for item in inner.all("limit") {
                if let Some(b) = item.as_block() {
                    limit_nodes.extend(b.nodes.iter().cloned());
                }
            }
            let body_nodes: Vec<Node> = inner
                .nodes
                .iter()
                .filter(|c| c.key != "limit")
                .cloned()
                .collect();
            let limit = self.conditions(&Block::new(limit_nodes));
            let body = self.conditions(&Block::new(body_nodes));

            let mut or_parts = earlier.clone();
            or_parts.push(not(&limit));
            or_parts.push(body);
            parts.push(or(or_parts));
            earlier.push(limit);
        }
        and(parts)
    }

    pub fn condition(&mut self, node: &Node) -> Condition {
        if let Some(block) = node.as_block() {
            return match node.key.as_str() {
                "AND" | "hidden_trigger" => self.conditions(block),
                "OR" => match self.conditions(block) {
                    Condition::And(p) => or(p),
                    other => other,
                },
                "NOT" => match self.conditions(block) {
                    Condition::And(p) => not(&or(p)),
                    other => not(&other),
                },
                "check_variable" => parse_check_variable(block).unwrap_or_else(|| {
                    Condition::Fact(Fact {
                        positive: true,
                        id: describe(node),
                        key: node.key.clone(),
                        op: node.op.clone().unwrap_or_default(),
                        value: None,
                    })
                }),
                _ => Condition::Fact(Fact {
                    positive: true,
                    id: describe(node),
                    key: node.key.clone(),
                    op: node.op.clone().unwrap_or_default(),
                    value: None,
                }),
            };
        }

        let val = node.as_text().unwrap_or("");
        let op = node.op.as_deref().unwrap_or("=");
        if node.key == "always" {
            return if val == "yes" {
                and(vec![])
            } else {
                or(vec![])
            };
        }
        if self.triggers.contains_key(&node.key) && matches!(val, "yes" | "no") {
            let meaning = self.meaning(&node.key, op, val);
            return if val == "yes" { meaning } else { not(&meaning) };
        }
        if val == "no" {
            return fact(&node.key, op, Some("yes"), false);
        }
        fact(&node.key, op, Some(val), true)
    }

    /// What a scripted trigger stands for. Stored first as a plain fact, so loops end.
    fn meaning(&mut self, key: &str, op: &str, val: &str) -> Condition {
        if !self.known.contains_key(key) {
            self.known
                .insert(key.to_string(), fact(key, op, Some(val), true));
            let block = self.triggers.get(key).cloned().unwrap_or_default();
            let cond = self.conditions(&block);
            self.known.insert(key.to_string(), cond);
        }
        self.known.get(key).unwrap().clone()
    }

    /// Can all of these be true together?
    pub fn possible(&self, conditions: &[&Condition]) -> bool {
        let salt = *self.salt.get_or_init(|| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for (flag, condition) in &self.implied {
                flag.hash(&mut h);
                condition.hash(&mut h);
            }
            let mut exclusive: Vec<_> = self.exclusive.iter().collect();
            exclusive.sort();
            exclusive.hash(&mut h);
            h.finish()
        });
        let key = crate::solve_cache::key(|h| {
            use std::hash::Hash;
            salt.hash(h);
            conditions.len().hash(h);
            for c in conditions {
                c.hash(h);
            }
        });
        let _ = crate::solve_cache::CACHE_READY.set(());
        if let Some(answer) = crate::solve_cache::get(key) {
            return answer;
        }
        let answer = self.solve(conditions);
        crate::solve_cache::put(key, answer);
        answer
    }

    fn solve(&self, conditions: &[&Condition]) -> bool {
        let mut encoder = Encoder::new(self);
        for condition in conditions {
            let l = encoder.encode(condition);
            encoder.solver.add_clause(vec![l]);
        }
        encoder.finish();
        encoder.solver.solve()
    }

    /// The exclusive set a fact picks a value in, such as the nation's tag.
    fn group_of(&self, f: &Fact) -> Option<String> {
        let val = f.value.as_ref()?;
        if !f.positive || f.op != "=" {
            return None;
        }
        if TAG_KEYS.contains(&f.key.as_str()) {
            Some(f.key.clone())
        } else if f.key == "has_country_flag" {
            self.exclusive.get(val).cloned()
        } else {
            None
        }
    }
}

/// Turns conditions into clauses for the SAT solver.
///
/// Each fact is a variable, and each and/or gets a variable that, when true, makes its parts
/// true. Since a NOT only ever sits on a fact, that one direction is enough. On top of that:
/// a flag makes its implied condition true, an exclusive set (such as the tag) can't have two
/// values, and two bounds on the same number or date can't both hold if they leave no gap.
struct Encoder<'a> {
    logic: &'a Logic,
    solver: Solver,
    vars: HashMap<String, u32>,
    facts: Vec<(u32, Fact)>,
    implied: HashMap<String, Lit>,
}

impl<'a> Encoder<'a> {
    fn new(logic: &'a Logic) -> Self {
        Self {
            logic,
            solver: Solver::new(),
            vars: HashMap::new(),
            facts: Vec::new(),
            implied: HashMap::new(),
        }
    }

    fn encode(&mut self, condition: &Condition) -> Lit {
        match condition {
            Condition::Fact(f) => {
                let var = match self.vars.get(&f.id) {
                    Some(&var) => var,
                    None => {
                        let var = self.solver.new_var();
                        self.vars.insert(f.id.clone(), var);
                        let mut plain = f.clone();
                        plain.positive = true;
                        self.facts.push((var, plain));
                        var
                    }
                };
                lit(var, f.positive)
            }
            Condition::And(parts) | Condition::Or(parts) if parts.len() == 1 => {
                self.encode(&parts[0])
            }
            Condition::And(parts) => {
                let node = lit(self.solver.new_var(), true);
                for part in parts {
                    let l = self.encode(part);
                    self.solver.add_clause(vec![negate(node), l]);
                }
                node
            }
            Condition::Or(parts) => {
                let node = lit(self.solver.new_var(), true);
                let mut clause = vec![negate(node)];
                for part in parts {
                    clause.push(self.encode(part));
                }
                self.solver.add_clause(clause);
                node
            }
        }
    }

    fn finish(&mut self) {
        let mut index = 0;
        while index < self.facts.len() {
            let (var, f) = self.facts[index].clone();
            index += 1;
            if f.key != "has_country_flag" {
                continue;
            }
            let Some(val) = &f.value else {
                continue;
            };
            let Some(condition) = self.logic.implied.get(val) else {
                continue;
            };
            let l = match self.implied.get(val) {
                Some(&l) => l,
                None => {
                    let l = self.encode(condition);
                    self.implied.insert(val.clone(), l);
                    l
                }
            };
            self.solver.add_clause(vec![lit(var, false), l]);
        }

        let mut groups: HashMap<String, Vec<(u32, &str)>> = HashMap::new();
        let mut ranges: HashMap<&str, Vec<(u32, &Fact, Vec<f64>)>> = HashMap::new();
        let mut var_cmps: Vec<(u32, &Fact, &str)> = Vec::new();
        for (var, f) in &self.facts {
            let Some(val) = &f.value else {
                continue;
            };
            if is_numeric_op(&f.op) {
                if let Some(nums) = to_numbers(val) {
                    ranges
                        .entry(f.key.as_str())
                        .or_default()
                        .push((*var, f, nums));
                } else if matches!(f.op.as_str(), "<" | ">" | "<=" | ">=" | "!=" | "==")
                    || f.key.contains('@')
                {
                    var_cmps.push((*var, f, val.as_str()));
                }
            }
            if let Some(group) = self.logic.group_of(f) {
                groups.entry(group).or_default().push((*var, val.as_str()));
            }
        }

        let mut clauses = Vec::new();
        for members in groups.values() {
            for (i, (a, first)) in members.iter().enumerate() {
                for (b, second) in &members[i + 1..] {
                    if first != second {
                        clauses.push(vec![lit(*a, false), lit(*b, false)]);
                    }
                }
            }
        }
        for bounds in ranges.values() {
            for (i, (a, first, first_nums)) in bounds.iter().enumerate() {
                for (b, second, second_nums) in &bounds[i + 1..] {
                    for a_true in [true, false] {
                        for b_true in [true, false] {
                            let mut one = (*first).clone();
                            one.positive = a_true;
                            let mut two = (*second).clone();
                            two.positive = b_true;
                            let mut limits = HashMap::new();
                            narrow(&mut limits, &one, first_nums.clone());
                            if !narrow(&mut limits, &two, second_nums.clone()) {
                                clauses.push(vec![lit(*a, !a_true), lit(*b, !b_true)]);
                            }
                        }
                    }
                }
            }
        }

        // Cross-variable comparisons such as `check_variable = { num_battalions_with_type@motorized > num_battalions_with_type@infantry }`:
        // combine any single bound on the left variable and single bound on the right variable to rule out impossible triples.
        for (cmp_var, cmp_fact, rhs_key) in &var_cmps {
            let lhs_key = cmp_fact.key.as_str();
            if lhs_key == *rhs_key {
                for cmp_true in [true, false] {
                    let trivially_false = match (cmp_fact.op.as_str(), cmp_true) {
                        ("<" | ">" | "!=", true) => true,
                        ("<=" | ">=" | "=" | "==", false) => true,
                        _ => false,
                    };
                    if trivially_false {
                        clauses.push(vec![lit(*cmp_var, !cmp_true)]);
                    }
                }
                continue;
            }
            let Some(lhs_bounds) = ranges.get(lhs_key) else {
                continue;
            };
            let Some(rhs_bounds) = ranges.get(*rhs_key) else {
                continue;
            };
            for (la, l_fact, l_nums) in lhs_bounds {
                for (rb, r_fact, r_nums) in rhs_bounds {
                    for l_true in [true, false] {
                        for r_true in [true, false] {
                            let mut limits = HashMap::new();
                            let mut lf = (*l_fact).clone();
                            lf.positive = l_true;
                            let mut rf = (*r_fact).clone();
                            rf.positive = r_true;
                            if !narrow(&mut limits, &lf, l_nums.clone())
                                || !narrow(&mut limits, &rf, r_nums.clone())
                            {
                                continue;
                            }
                            for cmp_true in [true, false] {
                                if !var_cmp_possible(
                                    &limits,
                                    lhs_key,
                                    &cmp_fact.op,
                                    rhs_key,
                                    cmp_true,
                                ) {
                                    clauses.push(vec![
                                        lit(*la, !l_true),
                                        lit(*rb, !r_true),
                                        lit(*cmp_var, !cmp_true),
                                    ]);
                                }
                            }
                        }
                    }
                }
            }
        }

        for clause in clauses {
            self.solver.add_clause(clause);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdx::parse_text;

    fn eval_script(script: &str) -> bool {
        let mut logic = Logic::new(HashMap::new(), &[]);
        let block = parse_text(script, "test", None).unwrap();
        let cond = logic.conditions(&block);
        logic.possible(&[&cond])
    }

    #[test]
    fn handles_gte_lte_and_check_variable_shorthand() {
        assert!(!eval_script(
            "num_of_military_factories >= 10\nnum_of_military_factories < 10"
        ));
        assert!(eval_script(
            "num_of_military_factories >= 10\nnum_of_military_factories <= 10"
        ));
        assert!(!eval_script(
            "check_variable = { num_battalions_with_type@support_robot < 1 }\n\
             check_variable = { num_battalions_with_type@support_robot = 3 }"
        ));
        assert!(eval_script(
            "check_variable = { num_battalions_with_type@support_robot < 1 }\n\
             check_variable = { num_battalions_with_type@support_robot = 0 }"
        ));
    }

    #[test]
    fn handles_variable_to_variable_check_variable() {
        assert!(!eval_script(
            "num_battalions_with_type@motorized = 0\n\
             num_battalions_with_type@infantry = 20\n\
             check_variable = { num_battalions_with_type@motorized > num_battalions_with_type@infantry }"
        ));
        assert!(eval_script(
            "num_battalions_with_type@motorized = 25\n\
             num_battalions_with_type@infantry = 20\n\
             check_variable = { num_battalions_with_type@motorized > num_battalions_with_type@infantry }"
        ));
    }
}
