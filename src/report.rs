//! Compares a save with the mod's files: what nations want, what they aim for, and what they really built.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use indexmap::{IndexMap, IndexSet};
use rayon::prelude::*;
use regex::Regex;

use crate::access::{describe_access, Access, MissingUnit, When};
use crate::config::{Army, Config};
use crate::conflicts::{percent, AimAt, Conflicts, Group, TargetId};
use crate::files::compare;
use crate::game::Game;
use crate::logic::Condition;
use crate::match_div::{clean_num, match_score};
use crate::outlook::{is_certain, none, ratios_in, read_strategies, script, Strategy};
use crate::pdx::{parse_text, Failure, Result};
use crate::run::RunInfo;
use crate::save::{each_save, Save, SavedNation, SavedTemplate};
use crate::version::version_warnings;
use crate::xp::{self, GroupWeight};

/// Wanting fewer divisions than this is too little to call missing.
const WORTH_LISTING: f64 = 3.0;
const TAGS_SHOWN: usize = 12;
const TEMPLATES_SHOWN: usize = 20;
const NO_ROLE: &str = "starting templates";
/// Stock worth less IC than this isn't worth pointing out.
const WASTED_IC: f64 = 300.0;
/// Gear is idle when fewer divisions than this use it.
const IDLE_SHARE: f64 = 0.1;
/// Stock beyond this many times what the divisions hold is more than reinforcing them needs.
const RESERVE: f64 = 2.0;
/// An army type this old should be in more of the army than this.
const PICKED_YEARS: f64 = 2.0;
const PICKED_SHARE: f64 = 0.25;
const ARMY_FLAG: &str = "ai_army_focus_";
const START_FLAG: &str = "ai_start_";
/// Expected units need at least this share of divisions.
const EXPECTED_SHARE: f64 = 0.1;
/// More than half of them still on starting templates means they aren't being upgraded.
const STARTING_SHARE: f64 = 0.5;

/// Ratios this close are the same. The save only has whole divisions, so small armies get more
/// room.
fn close_enough(wanted: f64) -> f64 {
    if wanted == 0.0 {
        f64::INFINITY
    } else {
        (60.0 / wanted).max(2.0)
    }
}

fn design_year_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{4}) [A-Z]$").unwrap())
}

fn date_file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{4})_(\d\d)\.hoi4(\.zst)?$").unwrap())
}

/// Repeats are counted, so with several runs `ITZ (4)` means it happened in 4 of them.
fn list_some(items: &[String]) -> String {
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for item in items {
        *counts.entry(item.as_str()).or_insert(0) += 1;
    }
    let mut most_first: Vec<(&str, usize)> = counts.into_iter().collect();
    most_first.sort_by(|a, b| b.1.cmp(&a.1));
    let names: Vec<String> = most_first
        .into_iter()
        .map(|(item, times)| {
            if times > 1 {
                format!("{item} ({times})")
            } else {
                item.to_string()
            }
        })
        .collect();
    let shown = names[..names.len().min(TAGS_SHOWN)].join(", ");
    let hidden = names.len().saturating_sub(TAGS_SHOWN);
    if hidden > 0 {
        format!("{shown} and {hidden} more")
    } else {
        shown
    }
}

/// One line per key, listing the nations it applies to.
fn list_by_key(map: &IndexMap<String, Vec<String>>) -> Vec<String> {
    let mut entries: Vec<(&String, &Vec<String>)> = map.iter().collect();
    entries.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| compare(a.0, b.0)));
    entries
        .into_iter()
        .map(|(key, tags)| format!("   {key}: {}", list_some(tags)))
        .collect()
}

fn count_roles(divisions: &[(Arc<SavedTemplate>, usize)]) -> IndexMap<String, usize> {
    let mut roles = IndexMap::new();
    for (tpl, amount) in divisions {
        let name = tpl.role.as_deref().unwrap_or(NO_ROLE).to_string();
        *roles.entry(name).or_insert(0) += *amount;
    }
    roles
}

#[derive(Debug, Clone)]
pub struct RoleRatio {
    pub role: String,
    pub expected: f64,
    pub real: Option<f64>,
    pub same: bool,
    pub unsure: bool,
    pub ratio: f64,
}

/// Ratios the save can be checked against: the game saved one, and one side isn't zero.
fn checkable(ratios: &[RoleRatio]) -> Vec<&RoleRatio> {
    ratios
        .iter()
        .filter(|r| {
            if let Some(real) = r.real {
                r.expected != 0.0 || real.round() != 0.0
            } else {
                false
            }
        })
        .collect()
}

#[derive(Clone)]
pub struct BestMatch {
    pub template: Arc<SavedTemplate>,
    pub score: f64,
}

#[derive(Clone)]
pub struct Aim {
    pub tid: TargetId,
    pub target_name: String,
    pub role_name: String,
    pub best: Option<BestMatch>,
    pub built: bool,
    pub locked: Vec<MissingUnit>,
}

pub struct NationReport<'a> {
    pub saved: &'a SavedNation,
    pub date: String,
    pub ratios: Vec<RoleRatio>,
    pub aims: Vec<Aim>,
    pub weights: Vec<GroupWeight>,
}

/// Everything `Report::load` reads.
const READ_AT_START: &[&str] = &[
    "common/ai_strategy",
    "common/ai_templates",
    "common/decisions",
    "common/national_focus",
    "common/scripted_effects",
    "common/scripted_triggers",
    "common/technologies",
    "common/units",
    "events",
    "history/countries",
    "history/states",
];

pub struct Report {
    pub config: Config,
    pub access: Access,
    pub strategies: Vec<Strategy>,
    pub techs: Vec<String>,
    pub flags: Vec<String>,
}

impl Report {
    pub fn load() -> Result<Self> {
        crate::pdx::read_ahead(READ_AT_START);
        let config = Config::load()?;
        let mut conflicts = Conflicts::load(&config.focuses())?;
        // a nation keeps its army type even if it would no longer be allowed to pick it.
        conflicts.logic.implied.clear();
        let strategies = read_strategies(&mut conflicts.logic);
        let game = Game::new(conflicts);
        let access = Access::new(game);

        let mut rules: Vec<&Condition> = Vec::new();
        for s in &strategies {
            rules.push(&s.allowed);
            rules.push(&s.enable);
        }
        for group in &access.game.conflicts.groups {
            rules.push(&group.nations);
            for m in &group.upgrade.modifiers {
                rules.push(&m.condition);
            }
            for t in &group.targets {
                rules.push(&t.enable);
                for m in &t.upgrade.modifiers {
                    rules.push(&m.condition);
                }
            }
        }
        let techs = Access::techs_in(&rules);
        let flags: Vec<String> = Access::flags_in(&rules).into_iter().collect();

        Ok(Self {
            config,
            access,
            strategies,
            techs,
            flags,
        })
    }

    /// The battalions and support companies the nation can currently put into a template.
    pub fn unlocked_units(&self, saved: &SavedNation) -> HashSet<String> {
        if !saved.unlocked.is_empty() {
            return saved.unlocked.clone();
        }
        self.access
            .game
            .units
            .keys()
            .filter(|u| self.access.game.has_unit(u, &saved.techs))
            .cloned()
            .collect()
    }

    /// Everything the save says about a nation, as conditions the solver can use.
    pub fn facts_for(&mut self, saved: &SavedNation, save: &Save) -> Condition {
        let parts: Vec<i32> = save
            .date
            .split('.')
            .filter_map(|p| p.parse().ok())
            .collect();
        let (year, month, day) = (
            parts.first().copied().unwrap_or(2275),
            parts.get(1).copied().unwrap_or(1),
            parts.get(2).copied().unwrap_or(1),
        );

        let mut units = HashSet::new();
        for tpl in &saved.templates {
            for unit in tpl.division.units.keys() {
                units.insert(unit.clone());
            }
        }

        // Fielded battalion and support counts per subunit type, so `check_variable = { num_battalions_with_type@... }`
        // and `num_divisions` evaluate directly against what the nation fields in the save.
        let mut battalion_counts: IndexMap<String, f64> = IndexMap::new();
        for (tpl, count) in &saved.divisions {
            let div_count = *count as f64;
            for (unit, &n) in &tpl.division.units {
                *battalion_counts.entry(unit.clone()).or_insert(0.0) += n * div_count;
            }
        }

        let known = |key: &str, names: &[String], has: &HashSet<String>| -> [String; 2] {
            let mut yes = Vec::new();
            let mut no = Vec::new();
            for name in names {
                if has.contains(name) {
                    yes.push(name.clone());
                } else {
                    no.push(name.clone());
                }
            }
            [script(key, &yes), none(key, &no)]
        };

        let all_units: Vec<String> = self.access.game.units.keys().cloned().collect();
        let [t_yes, t_no] = known("has_tech", &self.techs, &saved.techs);
        let [f_yes, f_no] = known("has_country_flag", &self.flags, &saved.flags);
        let [u_yes, u_no] = known("has_template_containing_unit", &all_units, &units);

        let battalion_lines: String = all_units
            .iter()
            .map(|u| {
                let c = battalion_counts.get(u).copied().unwrap_or(0.0);
                format!("num_battalions_with_type@{u} = {}", clean_num(c))
            })
            .collect::<Vec<_>>()
            .join("\n");

        let lines = [
            format!(
                "tag = {}\noriginal_tag = {}\nis_ai = yes",
                saved.tag, saved.tag
            ),
            format!(
                "num_of_military_factories = {}\nnum_divisions = {}",
                clean_num(saved.factories),
                saved.size()
            ),
            battalion_lines,
            format!(
                "date > {year}.{month}.{}\ndate < {year}.{month}.{}",
                day - 1,
                day + 1
            ),
            t_yes,
            t_no,
            f_yes,
            f_no,
            u_yes,
            u_no,
        ];
        let parsed = parse_text(&lines.join("\n"), &saved.tag, None).unwrap_or_default();
        self.access.game.conflicts.logic.conditions(&parsed)
    }

    pub fn nation<'a>(&mut self, tag: &str, save: &'a Save) -> Result<NationReport<'a>> {
        let Some(saved) = save.nations.get(tag) else {
            return Err(Failure(format!("{tag} has no divisions in {}", save.file)));
        };
        if saved.size() == 0 {
            return Err(Failure(format!("{tag} has no divisions in {}", save.file)));
        }
        let facts = self.facts_for(saved, save);
        let mut nation = self.read_nation(saved, save, &facts);
        self.add_locked(&mut nation);
        Ok(nation)
    }

    /// Every nation with an army in the save, biggest first, worked out in parallel.
    pub fn nations<'a>(&mut self, save: &'a Save) -> Vec<NationReport<'a>> {
        let armies: Vec<(&SavedNation, Condition)> = save
            .armies()
            .into_iter()
            .map(|saved| (saved, self.facts_for(saved, save)))
            .collect();
        let this = &*self;
        let mut nations: Vec<NationReport<'a>> = armies
            .par_iter()
            .map(|(saved, facts)| this.read_nation(saved, save, facts))
            .collect();
        for nation in &mut nations {
            self.add_locked(nation);
        }
        nations
    }

    /// Everything but which units it still lacks, which needs the research cache.
    fn read_nation<'a>(
        &self,
        saved: &'a SavedNation,
        save: &Save,
        facts: &Condition,
    ) -> NationReport<'a> {
        let ratios = self.ratios_for(saved, facts);
        let aims = self.aims_for(saved, facts, &ratios);
        let owned = xp::owned_from_save(saved);
        let unlocked = self.unlocked_units(saved);
        let weights = xp::weights(
            &self.access.game.conflicts,
            &saved.tag,
            facts,
            &owned,
            Some(&unlocked),
        );
        NationReport {
            saved,
            date: save.date.clone(),
            ratios,
            aims,
            weights,
        }
    }

    /// The units each aim needs that the nation can't use yet, and how it could get them.
    fn add_locked(&mut self, nation: &mut NationReport<'_>) {
        let saved = nation.saved;
        for aim in &mut nation.aims {
            let units: Vec<String> = self
                .access
                .game
                .conflicts
                .target(aim.tid)
                .division
                .units
                .keys()
                .cloned()
                .collect();
            for unit in units {
                if !self.access.game.has_unit(&unit, &saved.techs) {
                    let access = self.access.unit_from(&unit, &saved.tag, &saved.techs);
                    aim.locked.push(MissingUnit { unit, access });
                }
            }
        }
    }

    /// What the game says each role's ratio is, next to what the files add up to. The save has
    /// role_ratio * divisions wanted / 100. With build_army on a role it isn't saved like that.
    fn ratios_for(&self, saved: &SavedNation, facts: &Condition) -> Vec<RoleRatio> {
        let logic = &self.access.game.conflicts.logic;
        let usable: Vec<Strategy> = self
            .strategies
            .iter()
            .filter(|s| is_certain(logic, facts, &s.allowed))
            .cloned()
            .collect();
        let res = ratios_in(logic, facts, &usable);
        let ordered: HashSet<&str> = res
            .active
            .iter()
            .filter(|s| s.kind == "build_army")
            .map(|s| s.role.as_str())
            .collect();
        let unsure: HashSet<&str> = res.maybe.iter().map(|s| s.role.as_str()).collect();

        let mut roles = IndexSet::new();
        for r in saved.wishes.keys() {
            roles.insert(r.clone());
        }
        for r in res.ratios.keys() {
            roles.insert(r.clone());
        }

        let mut out = Vec::new();
        for role in roles {
            let from_files = res.ratios.get(&role).copied().unwrap_or(0.0);
            let is_saved = saved.wishes.contains_key(&role)
                && saved.wanted != 0.0
                && !ordered.contains(role.as_str());
            let from_game = if is_saved {
                Some((saved.wishes[&role] / saved.wanted) * 100.0)
            } else {
                None
            };
            let same = match from_game {
                None => true,
                Some(fg) => (fg - from_files).abs() <= close_enough(saved.wanted),
            };
            out.push(RoleRatio {
                unsure: unsure.contains(role.as_str()),
                ratio: from_game.unwrap_or(from_files),
                role,
                expected: from_files,
                real: from_game,
                same,
            });
        }
        out
    }

    /// The template the AI is going for in every role it wants, and how close it has got.
    fn aims_for(&self, saved: &SavedNation, facts: &Condition, ratios: &[RoleRatio]) -> Vec<Aim> {
        let wanted: HashSet<&str> = ratios
            .iter()
            .filter(|r| r.ratio > 0.0)
            .map(|r| r.role.as_str())
            .collect();

        let mut aims = Vec::new();
        let group_count = self.access.game.conflicts.groups.len();
        for gi in 0..group_count {
            let group = &self.access.game.conflicts.groups[gi];
            if !group.allows(&saved.tag) || !group.roles.iter().any(|r| wanted.contains(r.as_str()))
            {
                continue;
            }
            let Some(tid) = self.aim_in(gi, facts) else {
                continue;
            };
            let target_div = self.access.game.conflicts.target(tid).division.clone();
            let target_name = self.access.game.conflicts.target(tid).name.clone();
            let role_name = self.access.game.conflicts.groups[gi].role_name();

            let mut best: Option<BestMatch> = None;
            for tpl in &saved.templates {
                let score = match_score(&tpl.division, &target_div);
                if best.as_ref().map(|b| score > b.score).unwrap_or(true) {
                    best = Some(BestMatch {
                        template: Arc::clone(tpl),
                        score,
                    });
                }
            }

            let built = best.as_ref().map(|b| b.score == 1.0).unwrap_or(false);
            aims.push(Aim {
                tid,
                target_name,
                role_name,
                best,
                built,
                locked: Vec::new(),
            });
        }
        aims
    }

    /// The template with the highest upgrade_prio, or None when it depends on something not in the
    /// save.
    fn aim_in(&self, gi: usize, facts: &Condition) -> Option<TargetId> {
        match self.access.game.conflicts.aim_in(gi, facts) {
            AimAt::One(tid) => Some(tid),
            _ => None,
        }
    }
}

fn describe_roles(nations: &[NationReport<'_>], runs: usize) -> Vec<String> {
    let mut roles: IndexMap<String, usize> = IndexMap::new();
    for n in nations {
        for (role, amount) in count_roles(&n.saved.divisions) {
            *roles.entry(role).or_insert(0) += amount;
        }
    }
    let total: usize = roles.values().sum();
    let heading = if runs > 1 {
        "Divisions in each role, on average:"
    } else {
        "Divisions in each role:"
    };
    let mut entries: Vec<(String, usize)> = roles.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| compare(&a.0, &b.0)));

    let mut lines = vec![heading.to_string()];
    for (role, amount) in entries {
        let per_run = ((amount as f64) / (runs as f64)).round() as i64;
        let share = if total == 0 {
            0.0
        } else {
            (amount as f64) / (total as f64)
        };
        lines.push(format!("   {role:<24}{per_run:>6} ({})", percent(share)));
    }
    lines
}

fn wanted_share(ratios: &[RoleRatio], item: &RoleRatio) -> f64 {
    if item.ratio <= 0.0 {
        return 0.0;
    }
    let total: f64 = ratios.iter().map(|r| r.ratio.max(0.0)).sum();
    if total == 0.0 {
        0.0
    } else {
        item.ratio / total
    }
}

/// Roles that use the same templates count as one, as the game only saves the first of them.
fn describe_missing_roles(nations: &[NationReport<'_>], groups: &[Group]) -> Vec<String> {
    let mut missing: IndexMap<String, Vec<String>> = IndexMap::new();
    for n in nations {
        let has = count_roles(&n.saved.divisions);
        let mut covered = HashSet::new();
        for g in groups {
            if g.roles.iter().any(|r| has.contains_key(r)) {
                for r in &g.roles {
                    covered.insert(r.clone());
                }
            }
        }
        for item in &n.ratios {
            if covered.contains(&item.role)
                || wanted_share(&n.ratios, item) * (n.saved.size() as f64) < WORTH_LISTING
            {
                continue;
            }
            missing
                .entry(item.role.clone())
                .or_default()
                .push(n.saved.tag.clone());
        }
    }
    let mut lines = vec!["Wanted, but they have none of it:".to_string()];
    lines.extend(list_by_key(&missing));
    if missing.is_empty() {
        lines.push("   nothing".to_string());
    }
    lines
}

/// Why a nation doesn't have a unit yet, without counts, so nations with the same problem group
/// together.
fn describe_block(m: &MissingUnit) -> String {
    match m.access.when {
        When::Research => format!(
            "{} (research {})",
            m.unit,
            m.access.tech.as_deref().unwrap_or("")
        ),
        When::Given => format!(
            "{} ({} only comes from {})",
            m.unit,
            m.access.tech.as_deref().unwrap_or(""),
            m.access
                .from
                .as_deref()
                .unwrap_or("a focus, event or decision")
        ),
        When::Never => match &m.access.tech {
            Some(t) => format!("{} (can never get {t})", m.unit),
            None => format!("{} (nothing unlocks it)", m.unit),
        },
        _ => m.unit.clone(),
    }
}

fn describe_aims(nations: &[NationReport<'_>], runs: usize) -> Vec<String> {
    let mut targets: IndexMap<TargetId, (String, Vec<Aim>)> = IndexMap::new();
    let mut locked: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut never: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut total = 0;
    let mut finished = 0;

    for n in nations {
        for aim in &n.aims {
            total += 1;
            if aim.built {
                finished += 1;
            }
            let label = format!("{} ({})", aim.target_name, aim.role_name);
            targets
                .entry(aim.tid)
                .or_insert_with(|| (label.clone(), Vec::new()))
                .1
                .push(aim.clone());
            if aim.locked.is_empty() {
                continue;
            }
            let blocks: Vec<String> = aim.locked.iter().map(describe_block).collect();
            let problem = format!("{label} needs {}", blocks.join(", "));
            let can_never = aim.locked.iter().any(|m| m.access.when == When::Never);
            let dest = if can_never { &mut never } else { &mut locked };
            dest.entry(problem).or_default().push(n.saved.tag.clone());
        }
    }

    let ending = if runs > 1 {
        ", counting every run:"
    } else {
        ":"
    };
    let mut lines = vec![format!(
        "AI templates they are going for, {finished} of {total} finished{ending}"
    )];
    let mut most_aimed: Vec<(String, Vec<Aim>)> = targets.into_values().collect();
    most_aimed.sort_by(|a, b| b.1.len().cmp(&a.1.len()));

    for (label, found) in most_aimed.iter().take(TEMPLATES_SHOWN) {
        let built = found.iter().filter(|a| a.built).count();
        let closeness: f64 = found
            .iter()
            .map(|a| a.best.as_ref().map(|b| b.score).unwrap_or(0.0).max(0.0))
            .sum();
        let closest = percent(closeness / (found.len() as f64));
        lines.push(format!(
            "   {label}: {built} of {} have it, {closest} like it on average",
            found.len()
        ));
    }
    if most_aimed.len() > TEMPLATES_SHOWN {
        lines.push(format!(
            "   and {} more",
            most_aimed.len() - TEMPLATES_SHOWN
        ));
    }
    lines.push(String::new());
    if !never.is_empty() {
        lines.push(
            "Going for something they can never build, so they will never finish it:".to_string(),
        );
        lines.extend(list_by_key(&never));
        lines.push(String::new());
    }
    lines.push("Going for something they haven't unlocked yet:".to_string());
    lines.extend(list_by_key(&locked));
    if locked.is_empty() {
        lines.push("   nothing".to_string());
    }
    lines
}

fn year_of(date: &str) -> f64 {
    let mut it = date.split('.');
    let y: f64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let m: f64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    y + (m - 1.0) / 12.0
}

/// The equipment a unit needs, such as { infantry_equipment: 100, power_armor_equipment: 20 }.
fn needs_of(game: &Game, unit: &str) -> IndexMap<String, f64> {
    let mut needs = IndexMap::new();
    if let Some(u) = game.units.get(unit) {
        for node in u.all("need") {
            if let Some(b) = node.as_block() {
                for child in &b.nodes {
                    let v: f64 = child.as_text().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                    *needs.entry(child.key.clone()).or_insert(0.0) += v;
                }
            }
        }
    }
    needs
}

/// Equipment some land unit needs. Planes, ships and supply gear never go into a division.
fn land_equipment(game: &mut Game) -> &HashSet<String> {
    if game.land_equipment.is_none() {
        let mut set = HashSet::new();
        let unit_names: Vec<String> = game
            .units
            .iter()
            .filter(|(_, settings)| settings.get("map_icon_category").is_some())
            .map(|(u, _)| u.clone())
            .collect();
        for u in unit_names {
            for eq in needs_of(game, &u).into_keys() {
                set.insert(eq);
            }
        }
        game.land_equipment = Some(set);
    }
    game.land_equipment.as_ref().unwrap()
}

/// Divisions that have a unit needing this equipment.
fn divisions_using(game: &Game, saved: &SavedNation, archetype: &str) -> usize {
    let mut using = 0;
    for (tpl, amount) in &saved.divisions {
        for unit in tpl.division.units.keys() {
            if needs_of(game, unit).contains_key(archetype) {
                using += *amount;
                break;
            }
        }
    }
    using
}

/// What one piece of a design costs to build. Designs without a cost take it from their parent or
/// archetype.
fn cost_of(game: &Game, name: &str) -> f64 {
    let mut cur = game.equipment.get(name);
    let mut depth = 0;
    while let Some(design) = cur {
        if let Some(cost) = design.get("build_cost_ic").and_then(|s| s.parse().ok()) {
            return cost;
        }
        depth += 1;
        if depth > 16 {
            break;
        }
        cur = design
            .get("parent")
            .or_else(|| design.get("archetype"))
            .and_then(|next| game.equipment.get(next));
    }
    0.0
}

/// How much of each equipment the fielded divisions hold when full.
fn held_by_divisions(game: &Game, saved: &SavedNation) -> IndexMap<String, f64> {
    let mut held = IndexMap::new();
    for (tpl, amount) in &saved.divisions {
        for (unit, &battalions) in &tpl.division.units {
            for (eq, needed) in needs_of(game, unit) {
                *held.entry(eq).or_insert(0.0) += needed * battalions * (*amount as f64);
            }
        }
    }
    held
}

struct WastedItem {
    archetype: String,
    idle: bool,
    amount: i64,
    ic: i64,
    share: f64,
}

/// Stock that isn't in a division or in training is IC spent on nothing. Idle is stock hardly any
/// division uses, surplus is far more than the divisions using it hold.
fn wasted_gear(game: &mut Game, saved: &SavedNation) -> Vec<WastedItem> {
    let mut stock: IndexMap<String, (f64, f64)> = IndexMap::new();
    for (name, &amount) in &saved.stock {
        let archetype = game
            .equipment
            .get(name)
            .and_then(|b| b.get("archetype"))
            .unwrap_or(name)
            .to_string();
        let cost = cost_of(game, name);
        let entry = stock.entry(archetype).or_insert((0.0, 0.0));
        entry.0 += amount;
        entry.1 += amount * cost;
    }
    let held = held_by_divisions(game, saved);
    let land = land_equipment(game).clone();
    let mut wasted = Vec::new();
    let size = saved.size() as f64;

    for (archetype, (amount, ic)) in stock {
        if !land.contains(&archetype) {
            continue;
        }
        let share = (divisions_using(game, saved, &archetype) as f64) / size;
        if share < IDLE_SHARE {
            if ic >= WASTED_IC {
                wasted.push(WastedItem {
                    archetype,
                    idle: true,
                    amount: amount.round() as i64,
                    ic: ic.round() as i64,
                    share,
                });
            }
            continue;
        }
        let extra = amount - RESERVE * held.get(&archetype).copied().unwrap_or(0.0);
        let extra_ic = (extra * ic) / amount;
        if extra > 0.0 && extra_ic >= WASTED_IC {
            wasted.push(WastedItem {
                archetype,
                idle: false,
                amount: extra.round() as i64,
                ic: extra_ic.round() as i64,
                share,
            });
        }
    }
    wasted.sort_by(|a, b| b.ic.cmp(&a.ic));
    wasted
}

struct IdleFac {
    archetype: String,
    factories: usize,
    share: f64,
}

/// Factories building land equipment that hardly any division uses.
fn idle_factories(game: &mut Game, saved: &SavedNation) -> Vec<IdleFac> {
    let mut lines: IndexMap<String, usize> = IndexMap::new();
    for (name, &factories) in &saved.lines {
        let archetype = game
            .equipment
            .get(name)
            .and_then(|b| b.get("archetype"))
            .unwrap_or(name)
            .to_string();
        *lines.entry(archetype).or_insert(0) += factories;
    }
    let land = land_equipment(game).clone();
    let size = saved.size() as f64;
    let mut idle = Vec::new();
    for (archetype, factories) in lines {
        if !land.contains(&archetype) {
            continue;
        }
        let share = (divisions_using(game, saved, &archetype) as f64) / size;
        if share < IDLE_SHARE {
            idle.push(IdleFac {
                archetype,
                factories,
                share,
            });
        }
    }
    idle.sort_by(|a, b| b.factories.cmp(&a.factories));
    idle
}

struct OldTemplate {
    role: String,
    old: String,
    amount: usize,
    newest: String,
    on_newest: usize,
}

/// Roles where most divisions are still on an older template than the newest one for that role.
fn old_templates(saved: &SavedNation) -> Vec<OldTemplate> {
    let mut by_role: IndexMap<String, Vec<(Arc<SavedTemplate>, usize)>> = IndexMap::new();
    for (tpl, amount) in &saved.divisions {
        if let Some(ref role) = tpl.role {
            by_role
                .entry(role.clone())
                .or_default()
                .push((Arc::clone(tpl), *amount));
        }
    }
    let mut found = Vec::new();
    for (role, fielded) in by_role {
        let mut newest: Option<Arc<SavedTemplate>> = None;
        for tpl in saved.templates.iter().chain(fielded.iter().map(|(t, _)| t)) {
            if tpl.role.as_deref() == Some(role.as_str())
                && newest.as_ref().map(|n| tpl.id > n.id).unwrap_or(true)
            {
                newest = Some(Arc::clone(tpl));
            }
        }
        let Some(newest) = newest else { continue };
        let mut on_newest = 0;
        let mut total = 0;
        let mut oldest: Option<(Arc<SavedTemplate>, usize)> = None;
        for (tpl, amount) in fielded {
            total += amount;
            if tpl.key_id == newest.key_id {
                on_newest += amount;
            } else if oldest.as_ref().map(|(_, a)| amount > *a).unwrap_or(true) {
                oldest = Some((tpl, amount));
            }
        }
        if let Some((old_tpl, amount)) = oldest {
            if (total - on_newest) * 2 > total {
                found.push(OldTemplate {
                    role,
                    old: old_tpl.name.clone(),
                    amount,
                    newest: newest.name.clone(),
                    on_newest,
                });
            }
        }
    }
    found
}

/// The year in a name the AI gives its designs, such as "Infantry 2279 A".
fn design_year(name: &str) -> f64 {
    design_year_re()
        .captures(name)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(0.0)
}

/// How much of a nation's army has the army type's unit in it.
fn share_with(saved: &SavedNation, unit: &str) -> f64 {
    let converted: usize = saved
        .divisions
        .iter()
        .filter(|(tpl, _)| tpl.division.units.contains_key(unit))
        .map(|(_, amt)| *amt)
        .sum();
    (converted as f64) / (saved.size() as f64)
}

struct Oddity {
    key: String,
    text: String,
}

/// An expected unit the AI stopped designing for, or whose divisions stayed on starting templates.
fn stale_designs(saved: &SavedNation, unit: &str, date: &str) -> Vec<Oddity> {
    let mut newest: f64 = 0.0;
    for tpl in &saved.templates {
        if tpl.role.is_some() && tpl.division.units.contains_key(unit) {
            newest = newest.max(design_year(&tpl.name));
        }
    }
    let mut found = Vec::new();
    if newest == 0.0 {
        found.push(Oddity {
            key: "never designed a template with an expected unit".into(),
            text: format!("never designed a template with {unit}"),
        });
    } else if year_of(date) - newest >= PICKED_YEARS {
        found.push(Oddity {
            key: "stopped designing templates with an expected unit".into(),
            text: format!("newest template with {unit} is from {}", newest as i64),
        });
    }
    let mut on_designs = 0usize;
    let mut all = 0usize;
    for (tpl, amount) in &saved.divisions {
        if tpl.division.units.contains_key(unit) {
            all += *amount;
            if tpl.role.is_some() {
                on_designs += *amount;
            }
        }
    }
    if all > 0 && (on_designs as f64) / (all as f64) < STARTING_SHARE {
        found.push(Oddity {
            key: "divisions with an expected unit stay on starting templates".into(),
            text: format!(
                "{} of divisions with {unit} are on starting templates",
                percent(1.0 - (on_designs as f64) / (all as f64))
            ),
        });
    }
    found
}

/// Army type flags that don't match what the army looks like.
fn army_mismatches(saved: &SavedNation, config: &Config, date: &str) -> Vec<Oddity> {
    let mut found = Vec::new();
    let mut picked: Option<&str> = None;
    for army in &config.armies {
        if saved.flags.contains(&format!("{ARMY_FLAG}{}", army.focus)) {
            picked = Some(army.focus.as_str());
        }
    }
    let wanted = config.expected.get(&saved.tag);
    if let Some(wanted) = wanted {
        if picked != Some(wanted.as_str()) {
            found.push(Oddity {
                key: "did not pick the army type it is expected to".into(),
                text: format!(
                    "expected to pick {wanted}, picked {}",
                    picked.unwrap_or("nothing yet")
                ),
            });
        }
    }
    let mut units: Vec<String> = config
        .expected_units
        .get(&saved.tag)
        .cloned()
        .unwrap_or_default();
    if let Some(wanted) = wanted {
        if let Some(army) = config.armies.iter().find(|a| &a.focus == wanted) {
            units.push(army.unit.clone());
        }
    }
    for unit in &units {
        let share = share_with(saved, unit);
        if share < EXPECTED_SHARE {
            found.push(Oddity {
                key: "barely fields a unit it is expected to".into(),
                text: format!(
                    "expected to field {unit}, {} of divisions use it",
                    percent(share)
                ),
            });
        }
        found.extend(stale_designs(saved, unit, date));
    }
    for army in &config.armies {
        let flag_name = format!("{ARMY_FLAG}{}", army.focus);
        if let Some(since) = saved.flag_dates.get(&flag_name) {
            let share = share_with(saved, &army.unit);
            if year_of(date) - year_of(since) >= PICKED_YEARS && share < PICKED_SHARE {
                let day = since.split('.').take(3).collect::<Vec<_>>().join(".");
                found.push(Oddity {
                    key: format!(
                        "picked {} 2 or more years ago, but few divisions use {}",
                        army.focus, army.unit
                    ),
                    text: format!(
                        "picked {} on {day}, {} of divisions use {}",
                        army.focus,
                        percent(share),
                        army.unit
                    ),
                });
            }
        }
        if saved.flags.contains(&format!("{START_FLAG}{}", army.focus)) {
            if let Some(p) = picked {
                if p != army.focus && !saved.flags.contains(&flag_name) {
                    found.push(Oddity {
                        key: format!("started as {}, picked something else", army.focus),
                        text: format!("started as {}, picked {p}", army.focus),
                    });
                }
            }
        }
    }
    found
}

/// Everything about a nation's army that doesn't add up, as { key, text } so runs can be put
/// together.
fn oddities(report: &mut Report, saved: &SavedNation, date: &str) -> Vec<Oddity> {
    let mut found = army_mismatches(saved, &report.config, date);
    for w in wasted_gear(&mut report.access.game, saved) {
        if w.idle {
            found.push(Oddity {
                key: format!("{} in stock, but few divisions use it", w.archetype),
                text: format!(
                    "{} {} in stock ({} IC), {} of divisions use it",
                    w.amount,
                    w.archetype,
                    w.ic,
                    percent(w.share)
                ),
            });
        } else {
            found.push(Oddity {
                key: format!("far more {} in stock than the divisions hold", w.archetype),
                text: format!(
                    "{} more {} than {}x what the divisions hold ({} IC)",
                    w.amount,
                    w.archetype,
                    clean_num(RESERVE),
                    w.ic
                ),
            });
        }
    }
    for i in idle_factories(&mut report.access.game, saved) {
        found.push(Oddity {
            key: format!(
                "factories building {}, but few divisions use it",
                i.archetype
            ),
            text: format!(
                "{} factories building {}, {} of divisions use it",
                i.factories,
                i.archetype,
                percent(i.share)
            ),
        });
    }
    for o in old_templates(saved) {
        found.push(Oddity {
            key: format!("{} divisions kept on an older template", o.role),
            text: format!(
                "{} {} divisions on {}, {} on the newer {}",
                o.amount, o.role, o.old, o.on_newest, o.newest
            ),
        });
    }
    found
}

fn describe_oddities(report: &mut Report, nations: &[NationReport<'_>]) -> Vec<String> {
    let mut by_key: IndexMap<String, Vec<String>> = IndexMap::new();
    for n in nations {
        for odd in oddities(report, n.saved, &n.date) {
            by_key.entry(odd.key).or_default().push(n.saved.tag.clone());
        }
    }
    let mut lines = vec!["Things that don't add up:".to_string()];
    lines.extend(list_by_key(&by_key));
    if lines.len() == 1 {
        lines.push("   nothing found".to_string());
    }
    lines
}

fn describe_armies(nations: &[NationReport<'_>], armies: &[Army]) -> Vec<String> {
    let mut lines =
        vec!["Army types picked, and how much of the army uses it, on average:".to_string()];
    for army in armies {
        let flag = format!("ai_army_focus_{}", army.focus);
        let mut shares: IndexMap<String, Vec<f64>> = IndexMap::new();
        for n in nations {
            if n.saved.flags.contains(&flag) {
                shares
                    .entry(n.saved.tag.clone())
                    .or_default()
                    .push(share_with(n.saved, &army.unit));
            }
        }
        if shares.is_empty() {
            continue;
        }
        let mut progress: Vec<(String, usize, f64)> = shares
            .into_iter()
            .map(|(tag, found)| {
                let len = found.len();
                let avg = found.into_iter().sum::<f64>() / (len as f64);
                (tag, len, avg)
            })
            .collect();
        progress.sort_by(|a, b| b.2.total_cmp(&a.2));
        let named: Vec<String> = progress
            .into_iter()
            .map(|(tag, runs, share)| {
                if runs > 1 {
                    format!("{tag} {} ({runs})", percent(share))
                } else {
                    format!("{tag} {}", percent(share))
                }
            })
            .collect();
        lines.push(format!("   {}: {}", army.focus, list_some(&named)));
    }
    if lines.len() == 1 {
        lines.push("   nobody has yet".to_string());
    }
    lines
}

fn describe_differences(nations: &[NationReport<'_>]) -> Vec<String> {
    let mut wrong: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut checked = 0;
    let mut same = 0;
    let mut unsure = 0;
    for n in nations {
        for r in checkable(&n.ratios) {
            checked += 1;
            if r.same {
                same += 1;
            } else if r.unsure {
                unsure += 1;
            } else {
                wrong.entry(r.role.clone()).or_default().push(format!(
                    "{} {} to {}",
                    n.saved.tag,
                    clean_num(r.expected),
                    r.real.unwrap_or(0.0).round() as i64
                ));
            }
        }
    }
    let mut lines = vec![
        format!("{same} of {checked} role ratios are what the files add up to"),
        format!("{unsure} more depend on something not in the save, such as stockpiles"),
    ];
    if !wrong.is_empty() {
        lines.push(
            "Different for no clear reason, from what the files say to what the save says:"
                .to_string(),
        );
    }
    lines.extend(list_by_key(&wrong));
    lines
}

/// While observing, the save's player is whichever nation was last looked at, so the test folder
/// says where it started.
fn describe_save(save: &Save) -> String {
    let day = save.date.split('.').take(3).collect::<Vec<_>>().join(".");
    if !save.observing {
        return format!("{}: {day}, played as {}", save.file, save.player);
    }
    match &save.start_tag {
        Some(tag) => format!("{}: {day}, started as {tag}", save.file),
        None => format!("{}: {day}, observed", save.file),
    }
}

/// Runs of one test all stop on the same date, so they share one line.
fn describe_saves(saves: &[Save], files: &[PathBuf]) -> Vec<String> {
    let Some(first) = saves.first() else {
        return Vec::new();
    };
    let same = saves
        .iter()
        .all(|s| s.date == first.date && s.player == first.player);
    if saves.len() == 1 || !same {
        return saves.iter().map(describe_save).collect();
    }
    let folders: Vec<String> = files
        .iter()
        .map(|f| {
            let abs = fs::canonicalize(f).unwrap_or_else(|_| f.clone());
            abs.parent()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    let desc = describe_save(first);
    let without_file = desc.split(": ").skip(1).collect::<Vec<_>>().join(": ");
    vec![format!("{}: {without_file}", list_some(&folders))]
}

/// With several saves, the nations of all of them are put together.
fn overview(report: &mut Report, saves: &[Save], files: &[PathBuf]) -> Result<Vec<String>> {
    let mut nations = Vec::new();
    for save in saves {
        nations.extend(report.nations(save));
    }
    let each = if saves.len() > 1 { " in each" } else { "" };
    let nation_count = ((nations.len() as f64) / (saves.len() as f64)).round() as i64;
    let total_divs: usize = nations.iter().map(|n| n.saved.size()).sum();
    let division_count = ((total_divs as f64) / (saves.len() as f64)).round() as i64;

    let mut lines = describe_saves(saves, files);
    lines.push(format!(
        "{nation_count} nations with an army{each}, {division_count} divisions{each}"
    ));

    let sec_roles = describe_roles(&nations, saves.len());
    let sec_missing = describe_missing_roles(&nations, &report.access.game.conflicts.groups);
    let sec_aims = describe_aims(&nations, saves.len());
    let sec_armies = describe_armies(&nations, &report.config.armies);
    let sec_odd = describe_oddities(report, &nations);
    let sec_diff = describe_differences(&nations);

    for sec in [
        sec_roles,
        sec_missing,
        sec_aims,
        sec_armies,
        sec_odd,
        sec_diff,
    ] {
        lines.push(String::new());
        lines.extend(sec);
    }
    Ok(lines)
}

fn fmt_row(name: &str, cells: &[&str]) -> String {
    let mut out = format!("   {name:<24}");
    for c in cells {
        out.push_str(&format!("{c:>8}"));
    }
    out
}

fn describe_nation_ratios(nation: &NationReport<'_>) -> Vec<String> {
    let has = count_roles(&nation.saved.divisions);
    let size = nation.saved.size() as f64;
    let share =
        |role: &str| -> String { percent((has.get(role).copied().unwrap_or(0) as f64) / size) };
    let mut shown: Vec<&RoleRatio> = nation
        .ratios
        .iter()
        .filter(|r| r.ratio > 0.0 || has.contains_key(&r.role))
        .collect();
    shown.sort_by(|a, b| b.ratio.total_cmp(&a.ratio));
    let shown_roles: HashSet<&str> = shown.iter().map(|r| r.role.as_str()).collect();

    let mut lines = vec![fmt_row("", &["files", "save", "wants", "has"])];
    for item in shown {
        let exp_str = format!("{}", clean_num(item.expected));
        let from_game = match item.real {
            None => "-".to_string(),
            Some(r) => format!("{}", r.round() as i64),
        };
        let wants_str = percent(wanted_share(&nation.ratios, item));
        let has_str = share(&item.role);
        let line = fmt_row(&item.role, &[&exp_str, &from_game, &wants_str, &has_str]);
        if item.same {
            lines.push(line);
        } else {
            let note = if item.unsure {
                "   depends on something not in the save"
            } else {
                "   different"
            };
            lines.push(format!("{line}{note}"));
        }
    }
    for role in has.keys() {
        if !shown_roles.contains(role.as_str()) {
            let has_str = share(role);
            lines.push(fmt_row(role, &["-", "-", "-", &has_str]));
        }
    }
    lines
}

fn describe_aim(aim: &Aim) -> Vec<String> {
    let fin = if aim.built { ", finished" } else { "" };
    let mut lines = vec![format!("   {}: {}{fin}", aim.role_name, aim.target_name)];
    if !aim.built {
        if let Some(ref best) = aim.best {
            lines.push(format!(
                "      closest is {}, {} like it",
                best.template.name,
                percent(best.score)
            ));
        }
    }
    for block in &aim.locked {
        let distance = if block.access.count.unwrap_or(0) > 0 {
            format!(", {}", describe_access(&block.access))
        } else {
            String::new()
        };
        lines.push(format!("      missing {}{distance}", describe_block(block)));
    }
    lines
}

fn describe_nation(report: &mut Report, save: &Save, tag: &str) -> Result<Vec<String>> {
    let nation = report.nation(tag, save)?;
    let mut lines = vec![
        describe_save(save),
        format!(
            "{tag}: {} divisions, wants {}",
            nation.saved.size(),
            clean_num(nation.saved.wanted)
        ),
        String::new(),
    ];
    lines.extend(describe_nation_ratios(&nation));
    lines.push(String::new());
    lines.push("Going for:".to_string());
    for aim in &nation.aims {
        lines.extend(describe_aim(aim));
    }
    if nation.aims.is_empty() {
        lines.push("   can't tell from the save".to_string());
    }
    let wanted: HashSet<String> = nation
        .ratios
        .iter()
        .filter(|r| r.ratio > 0.0)
        .map(|r| r.role.clone())
        .collect();
    lines.push(String::new());
    lines.extend(xp::describe(
        &report.access.game.conflicts,
        &nation.weights,
        &wanted,
    ));

    let saved_ref = nation.saved;
    let odd = oddities(report, saved_ref, &save.date);
    if !odd.is_empty() {
        lines.push(String::new());
        lines.push("Things that don't add up:".to_string());
        for item in odd {
            lines.push(format!("   {}", item.text));
        }
    }
    lines.push(String::new());
    lines.push("Divisions:".to_string());
    let mut most_first = saved_ref.divisions.clone();
    most_first.sort_by(|a, b| b.1.cmp(&a.1));
    for (tpl, amount) in most_first {
        lines.push(format!(
            "   {amount}x {} ({}): {}",
            tpl.name,
            tpl.role.as_deref().unwrap_or("no role"),
            tpl.division
        ));
    }
    Ok(lines)
}

/// Takes one or more saves, and a nation tag or None for every nation.
pub fn read_saves(files: &[PathBuf], tag: Option<&str>) -> Result<Vec<String>> {
    let mut report = Report::load()?;
    let mut saves = Vec::new();
    each_save(files, None, |_, save| {
        saves.push(save);
        Ok(())
    })?;
    let mut lines = version_warnings(files);
    let Some(tag) = tag.filter(|t| !t.is_empty()) else {
        lines.extend(overview(&mut report, &saves, files)?);
        return Ok(lines);
    };
    for (idx, save) in saves.iter().enumerate() {
        if idx > 0 {
            lines.push(String::new());
        }
        lines.extend(describe_nation(&mut report, save, tag)?);
    }
    Ok(lines)
}

struct Summary {
    divisions: f64,
    starting: f64,
    finished: f64,
    stuck: f64,
    armies: f64,
    odd: f64,
}

/// The numbers worth following from one save to the next.
fn summarise(report: &mut Report, save: &Save) -> Result<Summary> {
    let army_flags: Vec<String> = report
        .config
        .armies
        .iter()
        .map(|a| format!("ai_army_focus_{}", a.focus))
        .collect();
    let mut divisions = 0usize;
    let mut starting = 0usize;
    let mut aims = 0usize;
    let mut finished = 0usize;
    let mut stuck = 0usize;
    let mut armies = 0usize;
    let mut odd = 0usize;

    for nation in report.nations(save) {
        divisions += nation.saved.size();
        starting += count_roles(&nation.saved.divisions)
            .get(NO_ROLE)
            .copied()
            .unwrap_or(0);
        for aim in &nation.aims {
            aims += 1;
            if aim.built {
                finished += 1;
            }
            if !aim.locked.is_empty() {
                stuck += 1;
            }
        }
        if army_flags.iter().any(|f| nation.saved.flags.contains(f)) {
            armies += 1;
        }
        odd += checkable(&nation.ratios)
            .into_iter()
            .filter(|r| !r.same && !r.unsure)
            .count();
    }

    let div_denom = divisions.max(1) as f64;
    let aim_denom = aims.max(1) as f64;
    Ok(Summary {
        divisions: divisions as f64,
        starting: (starting as f64) / div_denom,
        finished: (finished as f64) / aim_denom,
        stuck: (stuck as f64) / aim_denom,
        armies: armies as f64,
        odd: odd as f64,
    })
}

struct NationSummary {
    divisions: f64,
    wanted: f64,
    roles: IndexMap<String, f64>,
    finished: usize,
    aims: usize,
}

/// One nation's army in one save.
fn summarise_nation(report: &mut Report, save: &Save, tag: &str) -> Result<Option<NationSummary>> {
    let Some(saved) = save.nations.get(tag) else {
        return Ok(None);
    };
    if saved.size() == 0 {
        return Ok(None);
    }
    let nation = report.nation(tag, save)?;
    let mut roles = IndexMap::new();
    let size = saved.size() as f64;
    for (role, amount) in count_roles(&saved.divisions) {
        roles.insert(role, (amount as f64) / size);
    }
    let finished = nation.aims.iter().filter(|a| a.built).count();
    Ok(Some(NationSummary {
        divisions: size,
        wanted: saved.wanted,
        roles,
        finished,
        aims: nation.aims.len(),
    }))
}

fn average<T, F: Fn(&T) -> f64>(items: &[T], read: F) -> f64 {
    if items.is_empty() {
        0.0
    } else {
        items.iter().map(read).sum::<f64>() / (items.len() as f64)
    }
}

/// Test saves are named by date, such as 2276_05.hoi4.
fn date_of(file: &Path) -> String {
    let s = file.to_string_lossy();
    if let Some(cap) = date_file_re().captures(&s) {
        format!("{}.{}", &cap[1], &cap[2])
    } else {
        s.into_owned()
    }
}

/// The saves of every run, grouped by date.
fn by_date(runs: &[RunInfo]) -> Vec<(String, Vec<PathBuf>)> {
    let mut dates: IndexMap<String, Vec<PathBuf>> = IndexMap::new();
    for r in runs {
        for file in &r.saves {
            dates.entry(date_of(file)).or_default().push(file.clone());
        }
    }
    let mut list: Vec<(String, Vec<PathBuf>)> = dates.into_iter().collect();
    list.sort_by(|a, b| compare(&a.0, &b.0));
    list
}

fn timeline_row(cells: &[String], widths: &[usize]) -> String {
    let mut text = String::new();
    for (i, cell) in cells.iter().enumerate() {
        text.push_str(&format!("{cell:>width$}", width = widths[i]));
    }
    text
}

fn overall_timeline(
    report: &mut Report,
    dates: &[(String, Vec<PathBuf>)],
    runs: usize,
) -> Result<Vec<String>> {
    let widths = [9, 7, 11, 11, 10, 9, 8, 9];
    let headers: Vec<String> = [
        "date",
        "runs",
        "divisions",
        "starting",
        "finished",
        "stuck",
        "armies",
        "odd",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let mut lines = vec![timeline_row(&headers, &widths)];

    for (date, files) in dates {
        let mut found = Vec::new();
        each_save(files, None, |_, save| {
            found.push(summarise(report, &save)?);
            Ok(())
        })?;
        let cells = vec![
            date.clone(),
            format!("{}/{runs}", files.len()),
            format!("{}", average(&found, |i| i.divisions).round() as i64),
            percent(average(&found, |i| i.starting)),
            percent(average(&found, |i| i.finished)),
            percent(average(&found, |i| i.stuck)),
            format!("{}", average(&found, |i| i.armies).round() as i64),
            format!("{}", average(&found, |i| i.odd).round() as i64),
        ];
        lines.push(timeline_row(&cells, &widths));
    }

    lines.extend([
        String::new(),
        "Divisions counts every nation together. Starting is the divisions still on a starting template, with no role yet.".to_string(),
        "Finished is the AI templates being gone for that someone has built, and stuck the ones that need a unit they don't have.".to_string(),
        "Armies is the nations that have picked an army type, and odd the role ratios that differ from the files for no clear reason.".to_string(),
    ]);
    Ok(lines)
}

/// The roles that ever make up the most of the army, biggest first.
fn biggest_roles(summaries: &[&NationSummary], limit: usize) -> Vec<String> {
    let mut biggest: IndexMap<String, f64> = IndexMap::new();
    for s in summaries {
        for (role, &share) in &s.roles {
            let entry = biggest.entry(role.clone()).or_insert(0.0);
            *entry = entry.max(share);
        }
    }
    let mut sorted: Vec<(String, f64)> = biggest.into_iter().collect();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    sorted.into_iter().take(limit).map(|(r, _)| r).collect()
}

fn nation_timeline(
    report: &mut Report,
    dates: &[(String, Vec<PathBuf>)],
    runs: usize,
    tag: &str,
) -> Result<Vec<String>> {
    struct Row {
        date: String,
        saves: usize,
        found: Vec<NationSummary>,
    }
    let mut rows = Vec::new();
    for (date, files) in dates {
        let mut found = Vec::new();
        each_save(files, None, |_, save| {
            if let Some(summary) = summarise_nation(report, &save, tag)? {
                found.push(summary);
            }
            Ok(())
        })?;
        rows.push(Row {
            date: date.clone(),
            saves: files.len(),
            found,
        });
    }

    let flat: Vec<&NationSummary> = rows.iter().flat_map(|r| r.found.iter()).collect();
    let shown = biggest_roles(&flat, 6);
    let mut widths = vec![9, 7, 11, 8, 10];
    for role in &shown {
        widths.push(role.len().max(7) + 2);
    }

    let mut headers: Vec<String> = ["date", "runs", "divisions", "wants", "finished"]
        .into_iter()
        .map(str::to_string)
        .collect();
    headers.extend(shown.iter().cloned());
    let mut lines = vec![timeline_row(&headers, &widths)];

    for row in rows {
        if row.found.is_empty() {
            let cells = vec![row.date, format!("{}/{runs}", row.saves), "0".to_string()];
            lines.push(timeline_row(&cells, &widths));
            continue;
        }
        let divisions = average(&row.found, |i| i.divisions).round() as i64;
        let wants = average(&row.found, |i| i.wanted).round() as i64;
        let built: usize = row.found.iter().map(|i| i.finished).sum();
        let aimed_for: usize = row.found.iter().map(|i| i.aims).sum();
        let mut cells = vec![
            row.date,
            format!("{}/{runs}", row.found.len()),
            format!("{divisions}"),
            format!("{wants}"),
            format!("{built}/{aimed_for}"),
        ];
        for role in &shown {
            cells.push(percent(average(&row.found, |i| {
                i.roles.get(role).copied().unwrap_or(0.0)
            })));
        }
        lines.push(timeline_row(&cells, &widths));
    }

    lines.push(String::new());
    lines.push(
        "Finished is the AI templates it is going for that it has built, across every run. The roles are each one's share of the army."
            .to_string(),
    );
    Ok(lines)
}

/// How a test went, save by save, averaged over its runs.
pub fn read_timeline(runs: &[RunInfo], tag: Option<&str>) -> Result<Vec<String>> {
    let mut report = Report::load()?;
    let dates = by_date(runs);
    let names = runs
        .iter()
        .map(|r| r.run.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let last_saves: Vec<PathBuf> = runs
        .iter()
        .filter_map(|r| r.saves.last().cloned())
        .collect();
    let tag_clean = tag.filter(|t| !t.is_empty());
    let timeline = match tag_clean {
        Some(t) => nation_timeline(&mut report, &dates, runs.len(), t)?,
        None => overall_timeline(&mut report, &dates, runs.len())?,
    };
    let mut out = version_warnings(&last_saves);
    out.push(format!(
        "{}, runs {names}, on average",
        tag_clean.unwrap_or("Every nation")
    ));
    out.push(String::new());
    out.extend(timeline);
    Ok(out)
}
