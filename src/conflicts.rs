//! Finds AI templates that compete, hide each other, or match the same divisions.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::{IndexMap, IndexSet};
use regex::Regex;

use crate::files::{base_name, compare, in_mod, list_files};
use crate::logic::{and, has_flag, is_nation, not, or, Condition, Logic};
use crate::match_div::{alike, list_units, match_score, Division};
use crate::pdx::{is_template, parse, Block, Failure, Node, Result};

const INFANTRY_LINES: &[&str] = &[
    "ai_infantry_line_demolitions",
    "ai_infantry_line_mixed",
    "ai_infantry_line_fireteam",
];
/// The chains marked `sideline = yes` in ai_chains.txt, which hold the rear.
pub struct Sideline {
    /// their roles, such as garrison
    pub roles: Vec<String>,
    /// main battalions only they use, such as militia: line roles should never design toward
    pub units: Vec<String>,
    /// the battalions only the other chains use: front line units that shouldn't end up in
    /// a sideline template
    pub line_units: HashSet<String>,
}

pub fn sideline() -> &'static Sideline {
    static ONE: std::sync::OnceLock<Sideline> = std::sync::OnceLock::new();
    ONE.get_or_init(|| {
        let chains = crate::chain_gen::load().unwrap_or_default();
        let mut roles = Vec::new();
        let mut units = Vec::new();
        let mut rear = HashSet::new();
        let mut front = HashSet::new();
        for c in &chains {
            if c.sideline {
                roles.extend(c.role_names().iter().cloned());
                units.extend(c.mains());
                rear.extend(c.units());
            } else {
                front.extend(c.units());
            }
        }
        units.retain(|u| !front.contains(u));
        units.dedup();
        Sideline {
            roles,
            units,
            line_units: front.difference(&rear).cloned().collect(),
        }
    })
}

/// Templates scoring this high against each other are called lookalikes.
const LOOKALIKE: f64 = 0.8;
const CLOSEST_SHOWN: usize = 10;
const DIVISION_FOLDERS: &[&str] = &["common", "events", "history/countries", "history/general"];
/// Keys in a modifier that set its amount rather than when it applies.
const AMOUNT_KEYS: &[&str] = &["factor", "add"];

fn tag_of_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([A-Z][A-Z0-9]{2})[_ ]").unwrap())
}

/// The nation in a file name such as ASS_2275.txt.
fn tag_of(file: &std::path::Path) -> Option<String> {
    let name = base_name(file);
    tag_of_re().captures(&name).map(|c| c[1].to_string())
}

pub fn percent(score: f64) -> String {
    format!("{}%", (score * 100.0).round() as i64)
}

pub fn overlaps(first: &IndexSet<String>, second: &IndexSet<String>) -> bool {
    first.iter().any(|item| second.contains(item))
}

fn overlaps_slice<S: AsRef<str>>(first: &IndexSet<String>, second: &[S]) -> bool {
    first
        .iter()
        .any(|item| second.iter().any(|s| s.as_ref() == item))
}

fn is_zero(modifier: &Block) -> bool {
    modifier
        .get("factor")
        .and_then(|v| v.parse::<f64>().ok())
        .map(|n| n == 0.0)
        .unwrap_or(false)
}

fn modifiers_of(block: &Block) -> Vec<Block> {
    block
        .get_block("upgrade_prio")
        .all("modifier")
        .filter_map(|m| m.as_block().cloned())
        .collect()
}

fn condition_of(modifier: &Block, logic: &mut Logic) -> Condition {
    let rules: Vec<Node> = modifier
        .nodes
        .iter()
        .filter(|n| !AMOUNT_KEYS.contains(&n.key.as_str()))
        .cloned()
        .collect();
    logic.conditions(&Block::new(rules))
}

/// True when no `factor = 0` modifier switches the template off.
fn not_zero(block: &Block, logic: &mut Logic) -> Condition {
    let mut still_on = Vec::new();
    for modifier in modifiers_of(block) {
        if is_zero(&modifier) {
            still_on.push(not(&condition_of(&modifier, logic)));
        }
    }
    and(still_on)
}

#[derive(Debug, Clone)]
pub struct PriorityModifier {
    pub factor: Option<f64>,
    pub condition: Condition,
}

#[derive(Debug, Clone)]
pub struct Priority {
    pub base: f64,
    pub modifiers: Vec<PriorityModifier>,
}

/// A template's base upgrade_prio, and the modifiers that can change it.
fn read_priority(block: &Block, logic: &mut Logic) -> Priority {
    let priority = block.get_block("upgrade_prio");
    let mut modifiers = Vec::new();
    for modifier in modifiers_of(block) {
        if is_zero(&modifier) {
            continue;
        }
        // false when the modifier adds to the priority instead of multiplying it.
        let multiplies = modifier.get("add").is_none() && modifier.get("factor").is_some();
        let factor = if multiplies {
            modifier.get("factor").and_then(|s| s.parse::<f64>().ok())
        } else {
            None
        };
        modifiers.push(PriorityModifier {
            factor,
            condition: condition_of(&modifier, logic),
        });
    }
    let base = priority
        .get("factor")
        .or_else(|| priority.get("base"))
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(1.0);
    Priority { base, modifiers }
}

/// Identifier for a target: (group_idx, target_idx_in_group).
pub type TargetId = (usize, usize);

/// The template a group aims for.
#[derive(Debug, Clone)]
pub enum AimAt {
    One(TargetId),
    /// One of these, depending on something the facts don't settle.
    OneOf(Vec<TargetId>),
    /// None of its templates can be on.
    Nothing,
}

/// One AI template.
#[derive(Debug, Clone)]
pub struct Target {
    pub name: String,
    pub enable: Condition,
    pub division: Division,
    pub replace_with: Option<String>,
    pub replace_at: f64,
    /// How alike the closest template and `replace_with` must be for the switch. The game
    /// documents no default; 0 is assumed when it's left out.
    pub min_match: f64,
    /// The division icon, shown by the sprite GFX_div_templ_<number>.
    pub icon: Option<u32>,
    pub upgrades_in_field: bool,
    pub upgrade: Priority,
}

impl Target {
    fn from_node(node: &Node, logic: &mut Logic) -> Self {
        let block = node.as_block().cloned().unwrap_or_default();
        let enable = and(vec![
            logic.conditions(&block.get_block("enable")),
            not_zero(&block, logic),
        ]);
        let division = Division::new(&block.get_block("target_template"));
        let replace_with = block.get("replace_with").map(str::to_string);
        let replace_at = block
            .get("replace_at_match")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);
        let min_match = block
            .get("target_min_match")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let icon = block.get("custom_icon").and_then(|s| s.parse::<u32>().ok());
        let upgrades_in_field = !block.get_block("can_upgrade_in_field").is_empty();
        let upgrade = read_priority(&block, logic);

        Self {
            name: node.key.clone(),
            enable,
            division,
            replace_with,
            replace_at,
            min_match,
            icon,
            upgrades_in_field,
            upgrade,
        }
    }

    pub fn units(&self) -> &IndexMap<String, f64> {
        &self.division.units
    }

    /// The unit it has most of.
    pub fn main_unit(&self) -> Option<&str> {
        let mut main: Option<(&str, f64)> = None;
        for (unit, &count) in &self.division.units {
            if main.map(|(_, c)| count > c).unwrap_or(true) {
                main = Some((unit.as_str(), count));
            }
        }
        main.map(|(u, _)| u)
    }
}

/// A block of templates that share a role and nation list.
#[derive(Debug, Clone)]
pub struct Group {
    pub file: String,
    pub name: String,
    pub roles: IndexSet<String>,
    pub available: IndexSet<String>,
    pub blocked: IndexSet<String>,
    pub nations: Condition,
    /// The group's own upgrade_prio: how likely the AI is to spend template XP on it.
    pub upgrade: Priority,
    pub targets: Vec<Target>,
}

impl Group {
    pub fn from_node(file: &std::path::Path, node: &Node, logic: &mut Logic) -> Self {
        let block = node.as_block().cloned().unwrap_or_default();
        let roles: IndexSet<String> = block
            .all("role")
            .filter_map(|n| n.as_text().map(str::to_string))
            .collect();
        let available: IndexSet<String> = block
            .get_block("available_for")
            .keys()
            .into_iter()
            .map(str::to_string)
            .collect();
        let blocked: IndexSet<String> = block
            .get_block("blocked_for")
            .keys()
            .into_iter()
            .map(str::to_string)
            .collect();

        let mut nation_parts: Vec<Condition> = blocked.iter().map(|t| not(&is_nation(t))).collect();
        if !available.is_empty() {
            nation_parts.push(or(available.iter().map(|t| is_nation(t)).collect()));
        }
        nation_parts.push(not_zero(&block, logic));

        let targets = block
            .nodes
            .iter()
            .filter(|n| is_template(n))
            .map(|n| Target::from_node(n, logic))
            .collect();

        let upgrade = read_priority(&block, logic);

        Self {
            file: base_name(file),
            name: node.key.clone(),
            roles,
            available,
            blocked,
            nations: and(nation_parts),
            upgrade,
            targets,
        }
    }

    pub fn role_name(&self) -> String {
        let mut sorted: Vec<&str> = self.roles.iter().map(String::as_str).collect();
        sorted.sort();
        sorted.join("/")
    }

    pub fn allows(&self, tag: &str) -> bool {
        !self.blocked.contains(tag) && (self.available.is_empty() || self.available.contains(tag))
    }
}

#[derive(Clone)]
pub struct StartingDivision {
    pub file: String,
    pub tag: Option<String>,
    pub division: Block,
}

/// The divisions in history/units, and the files that didn't parse. Read once per run: the tool
/// never writes history.
fn starting() -> &'static (Vec<StartingDivision>, Vec<String>) {
    static ONE: OnceLock<(Vec<StartingDivision>, Vec<String>)> = OnceLock::new();
    ONE.get_or_init(|| {
        let mut out = Vec::new();
        let mut broken = Vec::new();
        for file in list_files(&in_mod(&["history", "units"])) {
            if let Ok(block) = parse(&file, Some(&mut broken)) {
                for node in block.all("division_template") {
                    if let Some(div) = node.as_block() {
                        out.push(StartingDivision {
                            file: base_name(&file),
                            tag: tag_of(&file),
                            division: div.clone(),
                        });
                    }
                }
            }
        }
        (out, broken)
    })
}

/// Divisions focuses, events and decisions add, and the files that didn't parse. Only files
/// that mention a division template are parsed.
fn added() -> (Vec<StartingDivision>, Vec<String>) {
    let mut out = Vec::new();
    let mut broken = Vec::new();
    for file in crate::files::mod_texts().iter() {
        if !DIVISION_FOLDERS.iter().any(|f| file.under(f))
            || !file.text.contains("division_template")
        {
            continue;
        }
        if let Ok(block) = parse(&file.path, Some(&mut broken)) {
            for node in block.walk() {
                if node.key == "division_template" {
                    if let Some(div) = node.as_block() {
                        if !div.get_block("regiments").is_empty() {
                            out.push(StartingDivision {
                                file: base_name(&file.path),
                                tag: None,
                                division: div.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    (out, broken)
}

/// Loads every AI template, with the triggers needed to compare them.
pub struct Conflicts {
    pub logic: Logic,
    /// Before the monthly army type pick has set any focus.
    pub at_start: Condition,
    pub groups: Vec<Group>,
    targets_by_tag: HashMap<Option<String>, Vec<TargetId>>,
    pub broken_files: Vec<String>,
}

impl Conflicts {
    pub fn load(focuses: &[String]) -> Result<Self> {
        let mut triggers = HashMap::new();
        for file in list_files(&in_mod(&["common", "scripted_triggers"])) {
            for node in parse(&file, None)?.nodes {
                if let Some(crate::pdx::Value::Block(block)) = node.value {
                    triggers.insert(node.key, block);
                }
            }
        }
        let focus_flags: Vec<String> = focuses
            .iter()
            .map(|f| format!("ai_army_focus_{f}"))
            .collect();
        let line_flags: Vec<String> = INFANTRY_LINES.iter().map(|s| s.to_string()).collect();

        let mut logic = Logic::new(triggers.clone(), &[focus_flags.clone(), line_flags]);
        let at_start = and(focus_flags.iter().map(|f| not(&has_flag(f))).collect());

        for focus in focuses {
            if let Some(rule) = triggers.get(&format!("ai_can_focus_{focus}")) {
                let cond = logic.conditions(rule);
                logic.implied.insert(format!("ai_army_focus_{focus}"), cond);
            }
        }

        let mut groups = Vec::new();
        for file in list_files(&in_mod(&["common", "ai_templates"])) {
            for node in parse(&file, None)?.nodes {
                if node.is_block() {
                    groups.push(Group::from_node(&file, &node, &mut logic));
                }
            }
        }

        Ok(Self {
            logic,
            at_start,
            groups,
            targets_by_tag: HashMap::new(),
            broken_files: Vec::new(),
        })
    }

    /// Drops the targets worked out for each nation, after a group is swapped for another.
    pub fn forget_targets(&mut self) {
        self.targets_by_tag.clear();
    }

    pub fn target(&self, id: TargetId) -> &Target {
        &self.groups[id.0].targets[id.1]
    }

    pub fn all_target_ids(&self) -> Vec<TargetId> {
        let mut ids = Vec::new();
        for (gi, group) in self.groups.iter().enumerate() {
            for ti in 0..group.targets.len() {
                ids.push((gi, ti));
            }
        }
        ids
    }

    pub fn unused_templates(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for (gi, group) in self.groups.iter().enumerate() {
            let reached: HashSet<&str> = group
                .targets
                .iter()
                .filter_map(|t| t.replace_with.as_deref())
                .collect();
            for (ti, target) in group.targets.iter().enumerate() {
                if !self.logic.possible(&[&group.nations, &target.enable]) {
                    errors.push(format!(
                        "{}: {} can never be enabled",
                        group.file, target.name
                    ));
                    continue;
                }
                if reached.contains(target.name.as_str()) {
                    continue;
                }
                let winners = self.winners_over((gi, ti));
                if winners.is_empty() {
                    continue;
                }
                let names = winners
                    .iter()
                    .map(|&id| self.target(id).name.as_str())
                    .collect::<Vec<_>>()
                    .join(" or ");
                errors.push(format!(
                    "{}: {} is never used, because {names} always wins",
                    group.file, target.name
                ));
            }
        }
        errors
    }

    /// Templates in the same group that always win when both are on and the facts are true.
    pub fn rivals_of(&self, id: TargetId, facts: &[&Condition]) -> Vec<TargetId> {
        let group = &self.groups[id.0];
        let target = &group.targets[id.1];
        let (_, high) = self.priority_range(target, facts);
        let mut rivals = Vec::new();
        for (pos, other) in group.targets.iter().enumerate() {
            if pos == id.1 {
                continue;
            }
            let (low, _) = self.priority_range(other, facts);
            let wins_tie = pos < id.1 && low == high;
            if low > high || wins_tie {
                rivals.push((id.0, pos));
            }
        }
        rivals
    }

    /// The rivals that together always hide this template, or none.
    fn winners_over(&self, id: TargetId) -> Vec<TargetId> {
        let group = &self.groups[id.0];
        let target = &group.targets[id.1];
        let hides = |others: &[TargetId]| -> bool {
            let negs: Vec<Condition> = others
                .iter()
                .map(|&o| not(&self.target(o).enable))
                .collect();
            let mut conds: Vec<&Condition> = vec![&group.nations, &target.enable];
            conds.extend(negs.iter());
            !self.logic.possible(&conds)
        };

        let mut winners = self.rivals_of(id, &[]);
        if winners.is_empty() || !hides(&winners) {
            return Vec::new();
        }
        for winner in winners.clone() {
            let fewer: Vec<TargetId> = winners.iter().copied().filter(|&o| o != winner).collect();
            if hides(&fewer) {
                winners = fewer;
            }
        }
        winners
    }

    /// The lowest and highest upgrade_prio a template can have while all of these are true.
    pub fn priority_range(&self, target: &Target, facts: &[&Condition]) -> (f64, f64) {
        self.range_of(&target.upgrade, &target.enable, facts)
    }

    /// The lowest and highest an upgrade_prio can be while `enable` and the facts are true.
    pub fn range_of(
        &self,
        priority: &Priority,
        enable: &Condition,
        facts: &[&Condition],
    ) -> (f64, f64) {
        let mut low = priority.base;
        let mut high = priority.base;
        for m in &priority.modifiers {
            let mut conds = facts.to_vec();
            conds.push(enable);
            conds.push(&m.condition);
            if !self.logic.possible(&conds) {
                continue;
            }
            let Some(factor) = m.factor else {
                return (0.0, f64::INFINITY);
            };
            let neg = not(&m.condition);
            let mut neg_conds = facts.to_vec();
            neg_conds.push(enable);
            neg_conds.push(&neg);
            let always = !self.logic.possible(&neg_conds);
            low *= if always { factor } else { factor.min(1.0) };
            high *= if always { factor } else { factor.max(1.0) };
        }
        (low, high)
    }

    /// Which template of a group the AI aims for while the facts are true: the highest
    /// upgrade_prio of those enabled, the first in the file on a tie. More than one when it
    /// depends on something the facts don't settle.
    pub fn aim_in(&self, gi: usize, facts: &Condition) -> AimAt {
        let group = &self.groups[gi];
        struct Cand {
            tid: TargetId,
            certain: bool,
            low: f64,
            high: f64,
        }
        let mut open = Vec::new();
        for (ti, target) in group.targets.iter().enumerate() {
            if self
                .logic
                .possible(&[facts, &group.nations, &target.enable])
            {
                let both = and(vec![group.nations.clone(), target.enable.clone()]);
                let certain = !self.logic.possible(&[facts, &not(&both)]);
                let (low, high) = self.priority_range(target, &[facts]);
                open.push(Cand {
                    tid: (gi, ti),
                    certain,
                    low,
                    high,
                });
            }
        }
        if open.is_empty() {
            return AimAt::Nothing;
        }
        let mut floor = f64::NEG_INFINITY;
        for c in &open {
            if c.certain && c.low > floor {
                floor = c.low;
            }
        }
        // an earlier template wins a tie.
        let Some(first) = open.iter().position(|c| c.certain && c.low == floor) else {
            return AimAt::OneOf(open.iter().map(|c| c.tid).collect());
        };
        let mut could: Vec<TargetId> = Vec::new();
        for (idx, c) in open.iter().enumerate() {
            let may_win = c.high > floor || (c.high == floor && idx < first);
            if idx == first || may_win {
                could.push(c.tid);
            }
        }
        if could.len() == 1 {
            AimAt::One(could[0])
        } else {
            AimAt::OneOf(could)
        }
    }

    pub fn active_together(&self, first: TargetId, second: TargetId) -> bool {
        let g1 = &self.groups[first.0];
        let g2 = &self.groups[second.0];
        let t1 = &g1.targets[first.1];
        let t2 = &g2.targets[second.1];
        self.logic
            .possible(&[&g1.nations, &g2.nations, &t1.enable, &t2.enable])
    }

    fn groups_clash(&self, first: usize, second: usize) -> bool {
        let g1 = &self.groups[first];
        let g2 = &self.groups[second];
        if !overlaps(&g1.roles, &g2.roles) || !self.logic.possible(&[&g1.nations, &g2.nations]) {
            return false;
        }
        for t1 in 0..g1.targets.len() {
            for t2 in 0..g2.targets.len() {
                if self.active_together((first, t1), (second, t2)) {
                    return true;
                }
            }
        }
        false
    }

    /// Groups that share a role and can be on at once. Each clash is listed once.
    pub fn shared_roles(&self, only_groups: Option<&HashSet<usize>>) -> Vec<String> {
        let mut clashes: IndexMap<usize, IndexSet<usize>> = IndexMap::new();
        for i in 0..self.groups.len() {
            for j in (i + 1)..self.groups.len() {
                if let Some(only) = only_groups {
                    if !only.contains(&i) && !only.contains(&j) {
                        continue;
                    }
                }
                if self.groups_clash(i, j) {
                    clashes.entry(i).or_default().insert(j);
                    clashes.entry(j).or_default().insert(i);
                }
            }
        }

        let mut problems = Vec::new();
        loop {
            // taking the first one recorded on a tie (unlike max_by_key which returns the last tie).
            let mut busiest: Option<(usize, usize)> = None;
            for (&g, others) in &clashes {
                if busiest.map(|(_, sz)| others.len() > sz).unwrap_or(true) {
                    busiest = Some((g, others.len()));
                }
            }
            let Some((group_idx, len)) = busiest else {
                return problems;
            };
            if len == 0 {
                return problems;
            }
            let others = clashes.shift_remove(&group_idx).unwrap();
            let mut other_names: Vec<&str> = others
                .iter()
                .map(|&o| self.groups[o].name.as_str())
                .collect();
            other_names.sort();
            let group = &self.groups[group_idx];
            problems.push(format!(
                "{} role: {} can be active at the same time as {}",
                group.role_name(),
                group.name,
                other_names.join(", ")
            ));
            for o in others {
                if let Some(set) = clashes.get_mut(&o) {
                    set.shift_remove(&group_idx);
                }
            }
        }
    }

    pub fn looks_like(&self, first: TargetId, second: TargetId) -> bool {
        alike(&self.target(first).division, &self.target(second).division) >= LOOKALIKE
            && self.active_together(first, second)
    }

    /// Divisions nations have at the start.
    pub fn starting_divisions(&mut self) -> Vec<StartingDivision> {
        let (divisions, broken) = starting();
        self.broken_files.extend(broken.iter().cloned());
        divisions.clone()
    }

    /// Those, plus divisions added by focuses, events and decisions.
    pub fn existing_divisions(&mut self) -> Vec<StartingDivision> {
        let mut out = self.starting_divisions();
        let (divisions, broken) = added();
        self.broken_files.extend(broken);
        out.extend(divisions);
        out
    }

    /// Templates a nation could use. Conversions go last, so ties go to the final design.
    pub fn targets_for(&mut self, tag: Option<&str>) -> Vec<TargetId> {
        let key = tag.map(str::to_string);
        if let Some(cached) = self.targets_by_tag.get(&key) {
            return cached.clone();
        }
        let nation = match tag {
            Some(t) => is_nation(t),
            None => and(vec![]),
        };
        let mut finals = Vec::new();
        let mut conversions = Vec::new();
        for (gi, group) in self.groups.iter().enumerate() {
            for (ti, target) in group.targets.iter().enumerate() {
                if !self
                    .logic
                    .possible(&[&nation, &group.nations, &target.enable])
                {
                    continue;
                }
                if target.replace_with.is_none() {
                    finals.push((gi, ti));
                } else {
                    conversions.push((gi, ti));
                }
            }
        }
        finals.extend(conversions);
        self.targets_by_tag.insert(key, finals.clone());
        finals
    }

    /// Groups where divisions never move onto new designs, so only new divisions use them.
    pub fn stuck_groups(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for group in &self.groups {
            if group.targets.is_empty() || overlaps_slice(&group.roles, &sideline().roles) {
                continue;
            }
            if !group.targets.iter().any(|t| t.upgrades_in_field) {
                warnings.push(format!(
                    "{}: none of {}'s templates can upgrade in the field, so fielded divisions keep their old design",
                    group.file, group.name
                ));
            }
        }
        warnings
    }

    /// Line role targets made of militia that only hand over once matched. Until then the AI
    /// designs toward them, turning its best line template into militia.
    pub fn sideline_targets(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for group in &self.groups {
            if overlaps_slice(&group.roles, &sideline().roles) {
                continue;
            }
            for target in &group.targets {
                if let Some(main) = target.main_unit() {
                    if sideline().units.iter().any(|u| u == main) && target.replace_at > 0.0 {
                        warnings.push(format!(
                            "{}: {} is mostly {main} and needs a {} match before it hands over, so the AI can turn line templates into {main}. Use replace_at_match = 0",
                            group.file,
                            target.name,
                            percent(target.replace_at)
                        ));
                    }
                }
            }
        }
        warnings
    }

    /// Starting line divisions whose closest template is a garrison one, where they'd get no
    /// reinforcements. A garrison template built around the division's own main battalion
    /// doesn't count, as it was made for those divisions.
    pub fn sidelined_divisions(&mut self) -> Vec<String> {
        let mut claimed: IndexMap<TargetId, BTreeSet<String>> = IndexMap::new();
        let starting = self.starting_divisions();
        for item in starting {
            let current = Division::new(&item.division);
            let is_line = current
                .regiments
                .keys()
                .any(|u| sideline().line_units.contains(u));
            if !is_line {
                continue;
            }
            let candidates = self.targets_for(item.tag.as_deref());
            let mut best: Option<(TargetId, f64)> = None;
            for tid in candidates {
                let target = self.target(tid);
                if !self.logic.possible(&[&self.at_start, &target.enable]) {
                    continue;
                }
                let group = &self.groups[tid.0];
                let allowed = item.tag.as_deref().map(|t| group.allows(t)).unwrap_or(true);
                let score = match_score(&current, &target.division);
                if allowed && best.map(|(_, s)| score > s).unwrap_or(true) {
                    best = Some((tid, score));
                }
            }
            if let Some((tid, _)) = best {
                // a sideline template built around the division's own main battalion, such as
                // a police garrison for police divisions, was made for them.
                let own = current
                    .regiments
                    .iter()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map(|(u, _)| u.as_str());
                if own.is_some() && self.target(tid).main_unit() == own {
                    continue;
                }
                if overlaps_slice(&self.groups[tid.0].roles, &sideline().roles) {
                    claimed
                        .entry(tid)
                        .or_default()
                        .insert(item.tag.unwrap_or_else(|| "shared".to_string()));
                }
            }
        }
        let mut warnings = Vec::new();
        for (tid, tags) in claimed {
            let group = &self.groups[tid.0];
            let target = &group.targets[tid.1];
            let some = tags.iter().take(5).cloned().collect::<Vec<_>>().join(" ");
            let ellipsis = if tags.len() > 5 { " ..." } else { "" };
            let count_str = if tags.len() == 1 {
                "1 nation".to_string()
            } else {
                format!("{} nations", tags.len())
            };
            warnings.push(format!(
                "{}: {} is the closest match for starting line divisions of {count_str}, so they'd become {}: {some}{ellipsis}",
                group.file,
                target.name,
                group.role_name()
            ));
        }
        warnings
    }

    /// The divisions in the mod closest to an AI template.
    pub fn match_template(&mut self, name: &str) -> Result<Vec<String>> {
        let targets: Vec<TargetId> = self
            .all_target_ids()
            .into_iter()
            .filter(|&id| self.target(id).name == name)
            .collect();
        if targets.is_empty() {
            return Err(Failure(format!("{name} is not an AI template")));
        }
        let mut lines = Vec::new();
        for id in targets {
            lines.extend(self.closest_divisions(id));
        }
        Ok(lines)
    }

    fn closest_divisions(&mut self, tid: TargetId) -> Vec<String> {
        struct Entry {
            name: String,
            current: Division,
            score: f64,
            files: IndexSet<String>,
            usable: bool,
        }
        let target_div = self.target(tid).division.clone();
        let existing = self.existing_divisions();
        let mut found: IndexMap<String, Entry> = IndexMap::new();

        for item in existing {
            let current = Division::new(&item.division);
            if !current.shares_units_with(&target_div) {
                continue;
            }
            let name = item.division.get("name").unwrap_or("").to_string();
            let key = format!("{name} {current}");
            let score = match_score(&current, &target_div);
            let usable = match item.tag.as_deref() {
                None => true,
                Some(t) => self.targets_for(Some(t)).contains(&tid),
            };
            let entry = found.entry(key).or_insert_with(|| Entry {
                name,
                current,
                score,
                files: IndexSet::new(),
                usable: false,
            });
            entry.files.insert(item.file);
            entry.usable |= usable;
        }

        let mut closest: Vec<Entry> = found.into_values().collect();
        closest.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| compare(&a.name, &b.name))
        });

        let group = &self.groups[tid.0];
        let target = &group.targets[tid.1];
        let mut lines = vec![format!(
            "{} ({}, {}): {}",
            target.name,
            group.role_name(),
            group.file,
            target.division
        )];
        for entry in closest.iter().take(CLOSEST_SHOWN) {
            let mut iter = entry.files.iter();
            let first = iter.next().map(String::as_str).unwrap_or("");
            let rest = entry.files.len().saturating_sub(1);
            let more = if rest > 0 {
                format!(" and {rest} more")
            } else {
                String::new()
            };
            let warning = if entry.usable {
                ""
            } else {
                ", but that nation cannot use this AI template"
            };
            lines.push(format!(
                "  {}  {} ({first}{more}){warning}",
                percent(entry.score),
                entry.name
            ));
            let missing = list_units(&target.division.without(&entry.current));
            let extra = list_units(&entry.current.without(&target.division));
            if !missing.is_empty() {
                lines.push(format!("        missing: {missing}"));
            }
            if !extra.is_empty() {
                lines.push(format!("        extra: {extra}"));
            }
        }
        if closest.is_empty() {
            lines.push("  no division in the mod shares any units with it".to_string());
        }
        if closest.len() > CLOSEST_SHOWN {
            lines.push(format!(
                "  {} less similar divisions not shown",
                closest.len() - CLOSEST_SHOWN
            ));
        }
        lines
    }
}
