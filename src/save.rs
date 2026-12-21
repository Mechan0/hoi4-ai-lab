//! Reads a save game: what every nation has researched, built and decided.
//!
//! Saves are around 100 MB, so this cuts out the parts it needs and only parses those.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, OnceLock};
use std::thread;

use indexmap::IndexMap;
use rayon::prelude::*;
use regex::Regex;

use crate::files::base_name;
use crate::match_div::Division;
use crate::pdx::{parse_text, Failure, Result};

/// The number the game saves role wishes under, in ai = { ai_strategy = { type = 9 } }.
const ROLE_WISH: &str = "9";
const TEXT_SAVE: &[u8] = b"HOI4txt";
/// Each save takes a few hundred MB while it is read, so only this many are read at once.
const READ_AT_ONCE: usize = 8;
/// Test saves are kept compressed with zstd at this level.
const ZSTD_LEVEL: i32 = 9;

/// A save's bytes, unpacked if it is kept compressed.
pub fn save_bytes(file: &Path) -> std::io::Result<Vec<u8>> {
    let bytes = fs::read(file)?;
    if file.extension().is_some_and(|e| e == "zst") {
        zstd::decode_all(&bytes[..])
    } else {
        Ok(bytes)
    }
}

/// Whether a file is a save, kept whole or compressed.
pub fn is_save_name(name: &str) -> bool {
    name.ends_with(".hoi4") || name.ends_with(".hoi4.zst")
}

/// Writes a save compressed, through a temporary file so a half-written one never has the real name.
pub fn write_compressed(bytes: &[u8], dest: &Path) -> std::io::Result<()> {
    let packed = zstd::encode_all(bytes, ZSTD_LEVEL)?;
    let temp = dest.with_extension("tmp");
    fs::write(&temp, packed)?;
    fs::rename(&temp, dest)
}

/// Compresses the saves a test kept before they were kept compressed, and removes each one once
/// its compressed copy reads back the same.
pub fn compress_saves(runs: &[crate::run::RunInfo]) -> Result<Vec<String>> {
    let files: Vec<&Path> = runs
        .iter()
        .flat_map(|r| r.saves.iter())
        .filter(|f| f.extension().is_some_and(|e| e == "hoi4"))
        .map(|f| f.as_path())
        .collect();
    let mut before = 0;
    let mut after = 0;
    for batch in files.chunks(READ_AT_ONCE) {
        let sizes: Vec<Result<(u64, u64)>> = batch
            .par_iter()
            .map(|file| {
                let bytes = fs::read(file)?;
                let dest = file.with_extension("hoi4.zst");
                write_compressed(&bytes, &dest)?;
                if save_bytes(&dest)? != bytes {
                    let _ = fs::remove_file(&dest);
                    return Err(Failure(format!(
                        "{} didn't read back the same once compressed, so it was left as it was",
                        base_name(file)
                    )));
                }
                fs::remove_file(file)?;
                Ok((bytes.len() as u64, fs::metadata(&dest)?.len()))
            })
            .collect();
        for size in sizes {
            let (b, a) = size?;
            before += b;
            after += a;
        }
    }
    let mb = |n: u64| n as f64 / 1_000_000.0;
    Ok(vec![format!(
        "Compressed {} saves from {:.0} MB to {:.0} MB",
        files.len(),
        mb(before),
        mb(after)
    )])
}

fn country_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n\t([A-Z][A-Z0-9]{2})=\{\n").unwrap())
}

fn deployed_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n\t{4}division_template_id=\{ id=(\d+) ").unwrap())
}

fn flag_date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"\n\t{3}(\w+)=\{\n\t{4}value=\d+\n\t{4}date="([\d.]+)""#).unwrap()
    })
}

fn stock_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\n\t{4}equipment=\{\n\t{5}id=\{ id=(\d+) type=70 \}\n\t{5}amount=(-?[\d.]+)")
            .unwrap()
    })
}

fn mil_lines_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)\n\t{3}military_lines=\{.*?\n\t{3}\}").unwrap())
}

fn variant_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"equipment_variant_index=\{ id=(\d+)").unwrap())
}

fn active_fac_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n\t{4}active_factories=(\d+)").unwrap())
}

fn wish_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"ai_strategy=\{ type=(\d+) id=(\w+) value=(-?[\d.]+) \}").unwrap()
    })
}

/// Techs are saved with a level once they are done, such as
/// `\t\t\t\tbasic_train={\n\t\t\t\t\tlevel=1`.
fn researched_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n\t{4}(\w+)=\{\n\t{5}level=[1-9]").unwrap())
}

fn eq_entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n\t(\w+)=\{\n\t\tid=\{ id=(\d+) type=70 \}").unwrap())
}

fn creator_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\n\t\tcreator="(\w+)""#).unwrap())
}

fn start_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Z][A-Z0-9]{2})_\d{4}(?:_\d\d){5}[\\/]").unwrap())
}

fn order_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"division_template_id=\{ id=(\d+) type=\d+ \}\n\t*name="([^"]*)"\n\t*amount=(\d+)\n(?:\t*[a-z_]+=[^\n{]*\n)*?\t*role=(\w+)"#).unwrap()
    })
}

fn unlocked_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{ (\w+) yes\}").unwrap())
}

fn unquote(text: &str) -> String {
    text.trim_matches('"').to_string()
}

fn unquote_opt(text: Option<&str>) -> Option<String> {
    text.map(unquote)
}

/// Everything between `name={` and its closing brace, at this depth. Empty if there is none.
/// The number right after `key` in `text`, if there is one.
fn number_after(text: &str, key: &str) -> Option<f64> {
    let at = text.find(key)? + key.len();
    let digits: String = text[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    digits.parse().ok()
}

/// Everything between `name={` and its closing brace, at this depth. Empty if there is none.
fn section<'a>(text: &'a str, name: &str, depth: usize) -> &'a str {
    let tabs = "\t".repeat(depth);
    let opening = format!("\n{tabs}{name}={{\n");
    let Some(start) = text.find(&opening) else {
        return "";
    };
    let content_start = start + opening.len();
    let closing = format!("\n{tabs}}}");
    let search_from = content_start - 1;
    match text[search_from..].find(&closing) {
        Some(rel_end) => {
            let abs_end = search_from + rel_end;
            if abs_end >= content_start {
                &text[content_start..abs_end]
            } else {
                ""
            }
        }
        None => &text[content_start..],
    }
}

/// The value of `name=value` at this depth, or None.
fn value_of(text: &str, name: &str, depth: usize) -> Option<String> {
    let prefix = format!("\n{}{name}=", "\t".repeat(depth));
    let idx = text.find(&prefix)?;
    let val_start = idx + prefix.len();
    let rest = &text[val_start..];
    let val_end = rest.find('\n').unwrap_or(rest.len());
    Some(unquote(&rest[..val_end]))
}

/// The names of the blocks directly inside a section, found by the tabs before `name={`.
fn blocks_in(text: &str, depth: usize) -> HashSet<String> {
    let re = Regex::new(&format!(r"\n\t{{{depth}}}([^\t\n={{}}]+)=\{{")).unwrap();
    let padded = format!("\n{text}");
    re.captures_iter(&padded)
        .map(|c| c[1].to_string())
        .collect()
}

#[derive(Debug, Clone)]
pub struct SavedTemplate {
    pub id: i64,
    pub key_id: String,
    pub name: String,
    pub owner: Option<String>,
    pub role: Option<String>,
    pub obsolete: bool,
    pub division: Division,
}

/// A template a nation is training divisions from, and the role the AI is training them for.
pub struct Training {
    pub template_id: String,
    /// None if the template isn't in the save's list, which shouldn't happen.
    pub template: Option<Arc<SavedTemplate>>,
    pub name: String,
    pub role: String,
    pub amount: usize,
}

#[derive(Debug, Clone)]
struct EquipmentDesign {
    name: String,
    creator: Option<String>,
}

/// Current and required manpower and equipment, summed over divisions.
#[derive(Default)]
pub struct Readiness {
    pub identities: std::collections::BTreeMap<String, String>,
    pub fielded: Vec<Fielded>,
    pub men: f64,
    pub required: f64,
    pub gear: f64,
    pub need: f64,
}

/// Inventory and staffing for a single deployed division.
pub struct Fielded {
    pub last_combat: Option<String>,
    pub location: Option<u32>,
    pub identity: String,
    pub men: f64,
    pub template: Arc<SavedTemplate>,
    pub staffing: f64,
    pub gear: Vec<(String, String, f64)>,
    /// The division's own `experience` value in the save.
    pub experience: Option<f64>,
    /// Its organisation at the time of the save.
    pub organisation: Option<f64>,
    /// Its `army_current_supply_ratio` over its `max_supply`.
    pub supply: Option<f64>,
    /// The fuel it holds.
    pub fuel: Option<f64>,
}

/// Sum contributors to a division, including foreign manpower.
fn manpower(block: &str, key: &str) -> f64 {
    section(&format!("\n{block}"), key, 5)
        .lines()
        .filter_map(|line| number_after(line, " value="))
        .sum()
}

/// Soldiers assigned to active land training lines, including foreign contributors.
fn training_manpower(deployment: &str) -> f64 {
    deployment
        .split("army_manpower_value={")
        .skip(1)
        .filter_map(|block| block.split_once("\n\t\t\t\t\t\t}"))
        .flat_map(|(values, _)| values.lines())
        .filter_map(|line| number_after(line, " value="))
        .sum()
}

/// Limit each variant to the remaining demand for its archetype.
fn credit(left: &mut f64, amount: f64) -> f64 {
    let used = amount.min(*left);
    *left -= used;
    used
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    #[test]
    fn training_counts_assigned_soldiers_only() {
        let line = "army_manpower_value={\n\tvalue={ tag=NCR value=30 }\n\tvalue={ tag=MCA value=5 }\n\t\t\t\t\t\t}\narmy_manpower_need={\n\tvalue={ tag=NCR value=100 }\n\t\t\t\t\t\t}";
        assert_eq!(training_manpower(&line.repeat(2)), 70.);
        assert_eq!(training_manpower(""), 0.);
    }

    #[test]
    fn credits_variants_only_up_to_demand() {
        let mut left = 10.;
        assert_eq!(credit(&mut left, 7.), 7.);
        assert_eq!(credit(&mut left, 9.), 3.);
        assert_eq!(credit(&mut left, 1.), 0.);
    }

    #[test]
    fn separates_current_from_required() {
        let block="\t\t\t\t\tarmy_manpower_value={\n\t\t\t\t\t\tvalue={ tag=\"NCR\" value=35 }\n\t\t\t\t\t\tvalue={ tag=\"MCA\" value=40 }\n\t\t\t\t\t}\n\t\t\t\t\tarmy_manpower_need={\n\t\t\t\t\t\tvalue={ tag=\"NCR\" value=100 }\n\t\t\t\t\t}";
        assert_eq!(manpower(block, "army_manpower_value"), 75.);
        assert_eq!(manpower(block, "army_manpower_need"), 100.);
    }
}

/// Count equipment within each division and archetype before combining totals.
fn readiness(
    units: &str,
    templates: &IndexMap<String, Arc<SavedTemplate>>,
    equipment: &IndexMap<String, EquipmentDesign>,
    types: &HashMap<&str, &str>,
) -> Readiness {
    static ITEM: OnceLock<Regex> = OnceLock::new();
    let item = ITEM
        .get_or_init(|| Regex::new(r"id=\{ id=(\d+) type=70 \}\n\t{6}amount=([\d.]+)").unwrap());
    let mut result = Readiness::default();
    for part in units.split("\t\t\tdivision={\n").skip(1) {
        let body = part.split("\n\t\t\t}").next().unwrap();
        if let Some(id) = body
            .trim_start()
            .strip_prefix("id={ ")
            .and_then(|line| line.split_once(" }"))
            .map(|x| x.0)
        {
            let template = deployed_re()
                .captures(body)
                .map(|c| c[1].to_string())
                .unwrap_or_default();
            result.identities.insert(id.to_string(), template);
        }
        let mp = section(body, "army_manpower", 4);
        result.men += manpower(mp, "army_manpower_value");
        result.required += manpower(mp, "army_manpower_need");
        if mp.is_empty() {
            result.men = f64::NAN;
            result.required = f64::NAN;
        }
        let Some(template) = deployed_re()
            .captures(body)
            .and_then(|c| templates.get(&c[1]))
        else {
            result.need = f64::NAN;
            continue;
        };
        let mut field = Fielded {
            last_combat: value_of(body, "last_combat_date", 4),
            location: value_of(body, "location", 4).and_then(|s| s.parse().ok()),
            identity: body
                .trim_start()
                .strip_prefix("id={ ")
                .and_then(|s| s.split_once(" }"))
                .map(|x| x.0.to_owned())
                .unwrap_or_default(),
            men: manpower(mp, "army_manpower_value"),
            template: Arc::clone(template),
            staffing: (manpower(mp, "army_manpower_value") / manpower(mp, "army_manpower_need"))
                .min(1.),
            gear: Vec::new(),
            experience: value_of(body, "experience", 4).and_then(|s| s.parse().ok()),
            organisation: value_of(body, "organisation", 4).and_then(|s| s.parse().ok()),
            supply: value_of(body, "army_current_supply_ratio", 4)
                .and_then(|s| s.parse::<f64>().ok())
                .zip(value_of(body, "max_supply", 4).and_then(|s| s.parse::<f64>().ok()))
                .filter(|(_, most)| *most > 0.)
                .map(|(now, most)| now / most),
            fuel: value_of(body, "fuel", 4).and_then(|s| s.parse().ok()),
        };
        let Some(mut need) = crate::cost::Costs::get().requirements(&template.division) else {
            result.need = f64::NAN;
            continue;
        };
        result.need += need.values().sum::<f64>();
        let inventory = section(body, "equipment", 4);
        for c in item.captures_iter(inventory) {
            let Some(design) = equipment.get(&c[1]) else {
                result.gear = f64::NAN;
                continue;
            };
            let name = design.name.as_str();
            let kind = types.get(name).copied().unwrap_or(name);
            if let Some(left) = need.get_mut(kind) {
                match c[2].parse::<f64>() {
                    Ok(amount) => {
                        field
                            .gear
                            .push((kind.to_string(), name.to_string(), amount));
                        result.gear += credit(left, amount);
                    }
                    Err(_) => result.gear = f64::NAN,
                }
            } else if !types.contains_key(name) {
                result.gear = f64::NAN;
            }
        }
        result.fielded.push(field);
    }
    result
}

/// One nation in the save.
pub struct SavedNation {
    pub capital: Option<u32>,
    pub original_tag: Option<String>,
    pub capitulated: bool,
    pub relations: std::collections::BTreeMap<String, crate::encounters::Relation>,
    pub capitulation_date: Option<String>,
    pub last_surrender: Option<String>,
    pub opponents: Vec<(String, Option<bool>)>,
    pub economy: Economy,
    pub readiness: Readiness,
    pub tag: String,
    pub ideas: Vec<String>,
    pub techs: HashSet<String>,
    pub flags: HashSet<String>,
    /// The tag it takes its name and flag from when not its own, such as NCR_moore.
    pub cosmetic: Option<String>,
    /// The party in power, such as ruler, which picks between a tag's ideology flags.
    pub ruling: Option<String>,
    /// When each flag was set, such as `ai_army_focus_robots={ value=1 date="2278.5.1.1" }`.
    pub flag_dates: IndexMap<String, String>,
    /// Equipment in the stockpile by name, such as power_armor_equipment_1. Only what the nation
    /// designed itself counts, since captured or scavenged gear cost it nothing to build.
    pub stock: IndexMap<String, f64>,
    /// What its factories are building now, by design name.
    pub lines: IndexMap<String, usize>,
    pub wanted: f64,
    pub wishes: IndexMap<String, f64>,
    /// Fielded divisions: maps template Arc (keyed by template key_id) -> count.
    pub divisions: Vec<(Arc<SavedTemplate>, usize)>,
    pub templates: Vec<Arc<SavedTemplate>>,
    /// Its training orders, from deployment = { military_deployment_conveyor = { ... } }.
    pub training: Vec<Training>,
    pub training_men: f64,
    /// The battalions and support companies it can put in a template, from unlocked_subunits.
    pub unlocked: HashSet<String>,
    /// Military factories in the states it owns.
    pub factories: f64,
    /// Army experience it has.
    pub army_xp: Option<f64>,
    /// How much the AI wants to change a land template; grows daily and resets when it does.
    pub template_desire: Option<f64>,
    /// The same for upgrading land equipment and unlocking land doctrines.
    pub equipment_desire: Option<f64>,
    pub doctrine_desire: Option<f64>,
    /// Planes in its air wings, by the role the save gives each wing.
    pub planes: std::collections::BTreeMap<String, f64>,
    pub wings: Vec<Wing>,
    pub air_battles: Vec<AirBattle>,
}

impl SavedNation {
    fn parse(
        tag: String,
        text: &str,
        templates: &IndexMap<String, Arc<SavedTemplate>>,
        equipment: &IndexMap<String, EquipmentDesign>,
    ) -> Self {
        let ai = section(text, "ai", 2);
        let units_sec = section(text, "units", 2);
        let padded_text = format!("\n{text}");
        let technology = section(&padded_text, "technology", 2);
        let inner = section(&format!("\n{technology}"), "technologies", 3).to_owned();
        let tech_src = format!("\n{inner}");
        let techs: HashSet<String> = researched_re()
            .captures_iter(&tech_src)
            .map(|c| c[1].to_string())
            .collect();

        let flags_sec = section(text, "flags", 2);
        let flags = blocks_in(flags_sec, 3);
        let mut flag_dates = IndexMap::new();
        let padded_flags = format!("\n{flags_sec}");
        for cap in flag_date_re().captures_iter(&padded_flags) {
            flag_dates.insert(cap[1].to_string(), cap[2].to_string());
        }

        let mut economy = Economy::default();
        economy.completed = section(text, "focus", 2)
            .lines()
            .filter_map(|l| l.trim().strip_prefix("completed="))
            .map(|x| unquote(x).to_owned())
            .collect();
        economy.pending = text
            .split("\n\t\tdelayed_event={")
            .skip(1)
            .filter_map(|s| value_of(s.split("\n\t\t}").next()?, "event", 3))
            .collect();
        let mut stock = IndexMap::new();
        let production = section(text, "production", 2);
        economy.construction(production);
        let inventory = format!("\n{}", section(production, "equipments", 3));
        for cap in stock_re().captures_iter(&inventory) {
            let id = &cap[1];
            let amount: f64 = cap[2].parse().unwrap_or(0.0);
            if amount > 0. {
                economy.stock += amount;
                if let Some(d) = equipment.get(id) {
                    *economy.inventory.entry(d.name.clone()).or_default() += amount;
                }
                if equipment
                    .get(id)
                    .and_then(|d| d.creator.as_deref())
                    .is_some_and(|c| c != tag)
                {
                    economy.foreign += amount;
                }
            }
            if let Some(design) = equipment.get(id) {
                if design.creator.as_deref() == Some(tag.as_str()) && amount > 0.0 {
                    *stock.entry(design.name.clone()).or_insert(0.0) += amount;
                }
            }
        }

        let mut lines = IndexMap::new();
        for m in mil_lines_re().find_iter(production) {
            let line = m.as_str();
            let id = variant_id_re().captures(line).map(|c| c[1].to_string());
            let factories: usize = active_fac_re()
                .captures(line)
                .and_then(|c| c[1].parse().ok())
                .unwrap_or(0);
            economy.active_mils += factories as f64;
            if let Some(id) = id {
                if let Some(design) = equipment.get(&id) {
                    if factories > 0 {
                        if let Some(key) = value_of(line, "id", 4) {
                            let rates: Vec<_> = section(line, "factory_efficiencies", 4)
                                .split_whitespace()
                                .take(factories)
                                .filter_map(|s| s.parse::<f64>().ok())
                                .collect();
                            if rates.len() == factories {
                                economy.efficiencies.insert(
                                    key,
                                    (id.clone(), factories, rates.iter().sum::<f64>() / 100.),
                                );
                            }
                        }
                        *lines.entry(design.name.clone()).or_insert(0) += factories;
                    }
                }
            }
        }

        let wanted: f64 = value_of(ai, "num_wanted_divisions", 3)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        let mut wishes = IndexMap::new();
        for cap in wish_re().captures_iter(ai) {
            if &cap[1] == ROLE_WISH {
                if let Ok(v) = cap[3].parse::<f64>() {
                    wishes.insert(cap[2].to_string(), v);
                }
            }
        }

        let mut div_counts: IndexMap<String, (Arc<SavedTemplate>, usize)> = IndexMap::new();
        for cap in deployed_re().captures_iter(units_sec) {
            let id = &cap[1];
            if let Some(tpl) = templates.get(id) {
                let entry = div_counts
                    .entry(id.to_string())
                    .or_insert_with(|| (Arc::clone(tpl), 0));
                entry.1 += 1;
            }
        }
        let divisions: Vec<(Arc<SavedTemplate>, usize)> = div_counts.into_values().collect();

        let deployment = section(text, "deployment", 2);
        let training = order_re()
            .captures_iter(deployment)
            .map(|c| Training {
                template_id: c[1].to_string(),
                template: templates.get(&c[1]).cloned(),
                name: c[2].to_string(),
                amount: c[3].parse().unwrap_or(0),
                role: c[4].to_string(),
            })
            .collect();
        let unlocked = unlocked_re()
            .captures_iter(section(deployment, "unlocked_subunits", 3))
            .map(|c| c[1].to_string())
            .collect();

        let mut nation_templates = Vec::new();
        for tpl in templates.values() {
            if tpl.owner.as_deref() == Some(tag.as_str()) && !tpl.obsolete {
                nation_templates.push(Arc::clone(tpl));
            }
        }

        Self {
            tag,
            planes: std::collections::BTreeMap::new(),
            wings: Vec::new(),
            air_battles: Vec::new(),
            capital: value_of(text, "capital", 2).and_then(|s| s.parse().ok()),
            ideas: section(text, "ideas", 3)
                .split_whitespace()
                .map(unquote)
                .collect(),
            techs,
            flags,
            flag_dates,
            original_tag: value_of(text, "original_tag", 2),
            cosmetic: value_of(text, "cosmetic_tag", 2).filter(|c| !c.is_empty()),
            ruling: value_of(text, "ruling_party", 3),
            capitulated: value_of(text, "capitulated", 3).as_deref() == Some("yes"),
            relations: Default::default(),
            capitulation_date: value_of(text, "capitulated_date", 3),
            last_surrender: value_of(text, "last_surrender_date", 3),
            opponents: Vec::new(),
            economy,
            stock,
            lines,
            readiness: Readiness::default(),
            wanted,
            wishes,
            factories: 0.0,
            army_xp: number_after(text, "\n\t\t\tarmy_experience="),
            template_desire: number_after(ai, "desire_update_land_template="),
            equipment_desire: number_after(ai, "desire_upgrade_land_equipment="),
            doctrine_desire: number_after(ai, "desire_unlock_land_doctrine="),
            divisions,
            templates: nation_templates,
            training,
            training_men: training_manpower(deployment),
            unlocked,
        }
    }

    pub fn size(&self) -> usize {
        self.divisions.iter().map(|(_, c)| *c).sum()
    }
}

fn read_templates(text: &str, name: &str) -> IndexMap<String, Arc<SavedTemplate>> {
    let mut templates = IndexMap::new();
    let mut ignored = Vec::new();
    let sec = section(text, "division_templates", 0);
    let Ok(parsed) = parse_text(sec, name, Some(&mut ignored)) else {
        return templates;
    };
    for node in parsed.all("division_template") {
        let Some(value) = node.as_block() else {
            continue;
        };
        let Some(id_str) = value.get_block("id").get("id").map(str::to_string) else {
            continue;
        };
        let id_num: i64 = id_str.parse().unwrap_or(0);
        templates.insert(
            id_str.clone(),
            Arc::new(SavedTemplate {
                id: id_num,
                key_id: id_str,
                name: unquote_opt(value.get("name")).unwrap_or_default(),
                owner: unquote_opt(value.get("country")),
                role: unquote_opt(value.get("role")),
                obsolete: value.get("obsolete") == Some("yes"),
                division: Division::new(value),
            }),
        );
    }
    templates
}

/// Every equipment design in the game by its id, with the nation that designed it. Stockpiles only
/// save the id.
fn read_equipment(text: &str) -> IndexMap<String, EquipmentDesign> {
    let mut designs = IndexMap::new();
    let table = format!("\n{}", section(text, "equipments", 0));
    let entries: Vec<_> = eq_entry_re().captures_iter(&table).collect();
    for i in 0..entries.len() {
        let m = entries[i].get(0).unwrap();
        let name = entries[i][1].to_string();
        let id = entries[i][2].to_string();
        let end = entries
            .get(i + 1)
            .map(|next| next.get(0).unwrap().start())
            .unwrap_or(table.len());
        let body = &table[m.start()..end];
        let creator = creator_re().captures(body).map(|c| c[1].to_string());
        designs.insert(id, EquipmentDesign { name, creator });
    }
    designs
}

/// State assets by owner, independent of who controls or uses them.
#[derive(Default, Clone)]
pub struct Assets {
    pub infrastructure: HashMap<u32, (usize, usize)>,
    pub controlled: std::collections::BTreeSet<u32>,
    pub states: f64,
    pub by_state: HashMap<u32, [f64; 3]>,
    pub civ: f64,
    pub mil: f64,
    pub healthy_civ: f64,
    pub healthy_mil: f64,
    pub available: f64,
    pub population: f64,
}

/// Read building levels and manpower pools once per state.
fn read_factories(text: &str) -> HashMap<String, Assets> {
    static STATE: OnceLock<Regex> = OnceLock::new();
    let state_re = STATE.get_or_init(|| Regex::new(r"(?s)\n\t(\d+)=\{(\n.*?)\n\t\}").unwrap());
    let states = format!("\n{}", section(text, "states", 0));
    let mut found = HashMap::<String, Assets>::new();
    for cap in state_re.captures_iter(&states) {
        let body = &cap[2];
        let Some(owner) = value_of(body, "owner", 2) else {
            continue;
        };
        if let Ok(id) = cap[1].parse() {
            let controller = value_of(body, "controller", 2).unwrap_or_else(|| owner.clone());
            found.entry(controller).or_default().controlled.insert(id);
        }
        let a = found.entry(owner).or_default();
        let before = [a.civ, a.mil, a.available];
        a.states += 1.;
        let buildings = format!("\n{}", section(body, "buildings", 2));
        for (key, total, healthy) in [
            ("industrial_complex", &mut a.civ, &mut a.healthy_civ),
            ("arms_factory", &mut a.mil, &mut a.healthy_mil),
        ] {
            let building = section(&buildings, key, 3);
            *total += number_after(building, "level=").unwrap_or_default();
            *healthy += number_after(building, "healthy_levels=").unwrap_or_default();
        }
        let pool = section(body, "manpower_pool", 2);
        a.available += number_after(pool, "available=").unwrap_or_default();
        if let Ok(id) = cap[1].parse() {
            let infra = section(&buildings, "infrastructure", 3);
            let level = number_after(infra, "level=").unwrap_or_default() as usize;
            let healthy = number_after(infra, "healthy_levels=").unwrap_or_default() as usize;
            a.infrastructure.insert(id, (level, healthy));
            a.by_state.insert(
                id,
                [
                    a.civ - before[0],
                    a.mil - before[1],
                    a.available - before[2],
                ],
            );
        }
        a.population += number_after(pool, "total=").unwrap_or_default();
    }
    found
}

/// Active line assignments, excluding queued factories.
#[derive(Default)]
pub struct Economy {
    pub completed: std::collections::BTreeSet<String>,
    pub pending: Vec<String>,
    pub projects: Vec<crate::construction::Project>,
    pub inventory: HashMap<String, f64>,
    pub efficiencies: HashMap<String, (String, usize, f64)>,
    pub assets: Assets,
    pub active_mils: f64,
    pub construction: f64,
    pub building_mils: f64,
    pub building_civs: f64,
    pub stock: f64,
    pub foreign: f64,
}

impl Economy {
    fn construction(&mut self, production: &str) {
        let lines = section(production, "general_lines", 3);
        for line in lines.split("\n\t\t\t\t}\n") {
            let count = number_after(line, "active_factories=").unwrap_or_default();
            self.construction += count;
            let kind = match value_of(line, "template", 6).as_deref() {
                Some("industrial_complex") => 0,
                Some("arms_factory") => 1,
                Some("infrastructure") => 2,
                _ => continue,
            };
            if count > 0. && value_of(line, "allied_build", 5).as_deref() != Some("yes") {
                if let (Some(id), Some(state)) = (
                    value_of(line, "id", 5),
                    value_of(line, "location", 6).and_then(|s| s.parse().ok()),
                ) {
                    self.projects.push(crate::construction::Project {
                        id,
                        kind,
                        state,
                        count,
                        speed: number_after(line, "speed=").unwrap_or_default(),
                        cost: number_after(line, "cost=").unwrap_or_default(),
                        done: number_after(line, "produced=").unwrap_or_default(),
                        amount: number_after(line, "amount=").unwrap_or(1.) as usize,
                    });
                }
            }
            match value_of(line, "template", 6).as_deref() {
                Some("industrial_complex") => self.building_civs += count,
                Some("arms_factory") => self.building_mils += count,
                _ => {}
            }
        }
    }
}

/// One side's war score against the other: equipment damage and provinces captured.
fn war_score(body: &str, name: &str) -> Option<(f64, usize, Option<f64>)> {
    let at = body.find(&format!("{name}={{"))?;
    let rest = &body[at + name.len()..];
    let block = &rest[..rest.find("war_score_").unwrap_or(rest.len())];
    let damage = number_after(block, "equipment_damage=")?;
    let captured = block.find("captured_provinces={").map_or(0, |c| {
        let list = &block[c + "captured_provinces={".len()..];
        list[..list.find('}').unwrap_or(list.len())]
            .split_whitespace()
            .count()
    });
    Some((damage, captured, number_after(block, "air_damage_str=")))
}

/// A bilateral war relation can be stored under either participant.
/// Saved wing complement and mission status.
#[derive(serde::Serialize)]
pub struct Wing {
    pub role: String,
    pub count: f64,
    pub active: bool,
    pub mission: Option<String>,
    pub missions_done: Option<f64>,
    pub experience: Option<f64>,
    pub equipment: Vec<(String, f64)>,
}

fn read_air(
    text: &str,
    nations: &mut IndexMap<String, SavedNation>,
    designs: &IndexMap<String, EquipmentDesign>,
) {
    let air = section(text, "strategic_air", 0);
    for pool in air.split("\n\t\tair_wing_pool={").skip(1) {
        let Some((pool, _)) = pool.split_once("\n\t\t}") else {
            continue;
        };
        let Some(role) = value_of(pool, "definition", 3) else {
            continue;
        };
        for block in pool.split("\n\t\t\tair_wings={").skip(1) {
            let Some((body, _)) = block.split_once("\n\t\t\t}") else {
                continue;
            };
            let Some(tag) = value_of(body, "tag", 4) else {
                continue;
            };
            let Some(n) = nations.get_mut(&tag) else {
                continue;
            };
            let Some(count) = value_of(body, "count", 4).and_then(|v| v.parse::<f64>().ok()) else {
                continue;
            };
            *n.planes.entry(role.clone()).or_default() += count;
            let mission = section(body, "mission", 4);
            let equipment = body
                .split("\n\t\t\t\t\tequipment={")
                .skip(1)
                .filter_map(|item| {
                    let (item, _) = item.split_once("\n\t\t\t\t\t}")?;
                    let id = item.split_once("id={ id=")?.1.split_whitespace().next()?;
                    Some((
                        designs.get(id)?.name.clone(),
                        number_after(item, "amount=")?,
                    ))
                })
                .collect();
            n.wings.push(Wing {
                role: role.clone(),
                count,
                active: mission.lines().any(|l| l.trim() == "active=yes"),
                mission: mission
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("type=").map(str::to_owned)),
                missions_done: number_after(mission, "missions_done="),
                experience: number_after(body, "experience="),
                equipment,
            });
        }
    }
}

/// One unambiguous side of a land engagement visible at a checkpoint.
#[derive(Clone, serde::Serialize)]
pub struct AirBattle {
    pub id: String,
    pub opponent: String,
    pub province: String,
    pub days: Option<f64>,
    pub aa: Option<f64>,
    pub kills: f64,
    pub damage_str: f64,
    pub damage_org: f64,
    pub prevented_str: f64,
    pub prevented_org: f64,
}

fn read_land_air(text: &str, nations: &mut IndexMap<String, SavedNation>) {
    for part in section(text, "combat", 0).split("land_combat={").skip(1) {
        let Some((body, _)) = part.split_once("\n\t}") else {
            continue;
        };
        let Some(id) = value_of(body, "id", 2) else {
            continue;
        };
        let Some(province) = value_of(body, "location", 2) else {
            continue;
        };
        let sides = ["attacker", "defender"].map(|side| section(body, side, 2));
        let [Some(a), Some(b)] = sides.map(|side| {
            let participants = section(side, "weighted_participants", 3);
            let mut tags = participants.split('"').skip(1).step_by(2);
            let tag = tags.next()?.to_owned();
            tags.next().is_none().then_some(tag)
        }) else {
            continue;
        };
        for (tag, foe, side) in [(&a, &b, sides[0]), (&b, &a, sides[1])] {
            let Some(n) = nations.get_mut(tag) else {
                continue;
            };
            let value = |key| value_of(side, key, 3).and_then(|v| v.parse::<f64>().ok());
            n.air_battles.push(AirBattle {
                id: id.clone(),
                opponent: foe.clone(),
                province: province.clone(),
                days: number_after(body, "duration="),
                aa: value("anti_air_attack"),
                kills: value("air_kills").unwrap_or_default(),
                damage_str: value("air_damage_str").unwrap_or_default(),
                damage_org: value("air_damage_org").unwrap_or_default(),
                prevented_str: value("prevented_damage_str").unwrap_or_default(),
                prevented_org: value("prevented_damage_org").unwrap_or_default(),
            });
        }
    }
}

fn read_wars(text: &str, nations: &mut IndexMap<String, SavedNation>) {
    for part in text.split("\n\t\t\t\t\twar_relation={").skip(1) {
        let Some((body, _)) = part.split_once("\n\t\t\t\t\t}") else {
            continue;
        };
        let (Some(a), Some(b)) = (value_of(body, "first", 6), value_of(body, "second", 6)) else {
            continue;
        };
        let first = match value_of(body, "first_was_instigator", 6).as_deref() {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            _ => None,
        };
        for (tag, enemy, side) in [(&a, &b, first), (&b, &a, first.map(|v| !v))] {
            if let Some(n) = nations.get_mut(tag) {
                if !n.opponents.iter().any(|(t, _)| t == enemy) {
                    n.opponents.push((enemy.clone(), side));
                    if let Some(start) = value_of(body, "start_date", 6) {
                        let count =
                            |key| value_of(body, key, 6).and_then(|v| v.parse::<u64>().ok());
                        let x = count("first_casualties");
                        let y = count("second_casualties");
                        let (lost, inflicted) = if tag == &a { (x, y) } else { (y, x) };
                        let mut scores = [
                            war_score(body, "war_score_first_vs_second"),
                            war_score(body, "war_score_second_vs_first"),
                        ];
                        if tag != &a {
                            scores.reverse();
                        }
                        let [dealt, taken] = scores;
                        n.relations.insert(
                            enemy.clone(),
                            crate::encounters::Relation {
                                start,
                                lost,
                                inflicted,
                                equipment_damage: dealt.zip(taken).map(|(d, t)| (d.0, t.0)),
                                air_scores: [dealt.and_then(|v| v.2), taken.and_then(|v| v.2)],
                                captured: dealt.zip(taken).map(|(d, t)| (d.1, t.1)),
                            },
                        );
                    }
                }
            }
        }
    }
}

pub struct Save {
    pub controllers: HashMap<u32, String>,
    pub file: String,
    pub date: String,
    pub player: String,
    /// Test folders are named after the nation they start as, such as SKY_2026_12_17_00_28_21.
    pub start_tag: Option<String>,
    /// After observe, the player has no nation, which saves as ---.
    pub observing: bool,
    pub nations: IndexMap<String, SavedNation>,
    /// The members of each faction.
    pub factions: Vec<Vec<String>>,
}

/// The members of each faction, from the faction blocks after the nations.
fn read_factions(text: &str) -> Vec<Vec<String>> {
    text.match_indices("\nfaction={\n")
        .filter_map(|(at, _)| {
            let body = &text[at..];
            let start = body.find("\n\tmembers={")? + "\n\tmembers={".len();
            let end = start + body[start..].find('}')?;
            let tags: Vec<String> = body[start..end]
                .split_whitespace()
                .map(|t| t.trim_matches('"').to_string())
                .filter(|t| !t.is_empty())
                .collect();
            (!tags.is_empty()).then_some(tags)
        })
        .collect()
}

/// Province exceptions to state control.
fn province_control(text: &str) -> HashMap<u32, String> {
    let mut result = HashMap::new();
    for b in section(text, "provinces", 0).split("\n\t}") {
        if let Some((id, _)) = b.trim_start().split_once("={") {
            if let (Ok(id), Some(tag)) = (id.parse(), value_of(b, "controller", 2)) {
                result.insert(id, tag);
            }
        }
    }
    result
}

/// Reads saves several at a time, and hands them to `each` in the order given while the next ones are read.
pub fn each_save<P: AsRef<Path> + Sync>(
    files: &[P],
    types: Option<&HashMap<&str, &str>>,
    mut each: impl FnMut(&Path, Save) -> Result<()>,
) -> Result<()> {
    thread::scope(|scope| {
        let (send, receive) = sync_channel(READ_AT_ONCE);
        scope.spawn(move || {
            for batch in files.chunks(READ_AT_ONCE) {
                let saves: Vec<Result<Save>> = batch
                    .par_iter()
                    .map(|file| Save::read(file.as_ref(), types))
                    .collect();
                for save in saves {
                    if send.send(save).is_err() {
                        return;
                    }
                }
            }
        });
        for (file, save) in files.iter().zip(receive) {
            each(file.as_ref(), save?)?;
        }
        Ok(())
    })
}

impl Save {
    pub fn load(file: &Path) -> Result<Self> {
        Self::read(file, None)
    }

    /// Read division inventories only for comparisons.
    pub fn read(file: &Path, types: Option<&HashMap<&str, &str>>) -> Result<Self> {
        let fname = base_name(file);
        let bytes = save_bytes(file)?;
        if bytes.len() < TEXT_SAVE.len() || &bytes[..TEXT_SAVE.len()] != TEXT_SAVE {
            return Err(Failure(format!(
                "{fname} can't be read, because the game saved it in its own binary format. \
                 Set save_as_binary=no in settings.txt while the game is closed, then load it and save again. \
                 This doesn't work for ironman"
            )));
        }
        let raw_text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => e.into_bytes().into_iter().map(|b| b as char).collect(),
        };
        let text = raw_text.replace("\r\n", "\n");
        let date = value_of(&text, "date", 0).unwrap_or_default();
        let player = value_of(&text, "player", 0).unwrap_or_default();
        let resolved = fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        let start_tag = start_tag_re()
            .captures(&resolved.to_string_lossy())
            .map(|c| c[1].to_string());
        let observing = text.contains("\nplayer_countries={\n\t---={");

        let mut factories = read_factories(&text);
        let templates = read_templates(&text, &fname);
        let equipment = read_equipment(&text);
        let mut nations = IndexMap::new();

        if let Some(start) = text.find("\ncountries={\n") {
            let end = text[start..]
                .find("\nfaction={\n")
                .map(|off| start + off)
                .unwrap_or(text.len());
            let countries = &text[start..end];
            let headers: Vec<_> = country_re().captures_iter(countries).collect();
            for i in 0..headers.len() {
                let m = headers[i].get(0).unwrap();
                let tag = headers[i][1].to_string();
                let body_start = m.end() - 1;
                let body_end = headers
                    .get(i + 1)
                    .map(|next| next.get(0).unwrap().start())
                    .unwrap_or(countries.len());
                let mut nation = SavedNation::parse(
                    tag.clone(),
                    &countries[body_start..body_end],
                    &templates,
                    &equipment,
                );
                if let Some(types) = types {
                    let units = section(&countries[body_start..body_end], "units", 2);
                    nation.readiness = readiness(units, &templates, &equipment, types);
                }
                nation.economy.assets = factories.remove(&tag).unwrap_or_default();
                nation.factories = nation.economy.assets.mil;
                nations.insert(tag, nation);
            }
        }

        if types.is_some() {
            read_wars(&text, &mut nations);
            read_air(&text, &mut nations, &equipment);
            read_land_air(&text, &mut nations);
        }
        Ok(Self {
            controllers: if types.is_some() {
                province_control(&text)
            } else {
                HashMap::new()
            },
            file: fname,
            date,
            player,
            start_tag,
            observing,
            nations,
            factions: if types.is_some() {
                read_factions(&text)
            } else {
                Vec::new()
            },
        })
    }

    /// Nations with an army, biggest first.
    pub fn armies(&self) -> Vec<&SavedNation> {
        let mut list: Vec<&SavedNation> = self.nations.values().filter(|n| n.size() > 0).collect();
        list.sort_by(|a, b| b.size().cmp(&a.size()));
        list
    }
}

#[cfg(test)]
mod faction_tests {
    #[test]
    fn reads_faction_members() {
        let text = "\ncountries={\n}\nfaction={\n\tid={ id=1 type=88 }\n\tmembers={\n\t\t\"RRG\" \"TAA\"\n\t}\n\tmanpower_pool={\n\t}\n}\nfaction={\n\tmembers={\n\t\t\"BOS\"\n\t}\n}\n";
        assert_eq!(
            super::read_factions(text),
            vec![
                vec!["RRG".to_string(), "TAA".to_string()],
                vec!["BOS".to_string()]
            ]
        );
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;
    use crate::compare::context;

    fn fixture() -> Save {
        let mut nations = IndexMap::new();
        for (tag, body) in [
            ("NCR", ""),
            ("D08", "\n\t\toriginal_tag=\"NCR\"\n"),
            ("BOS", ""),
        ] {
            let mut n = SavedNation::parse(tag.into(), body, &IndexMap::new(), &IndexMap::new());
            n.economy.assets.states = if tag == "D08" { 0. } else { 1. };
            nations.insert(tag.into(), n);
        }
        Save {
            controllers: HashMap::new(),
            file: String::new(),
            date: String::new(),
            player: String::new(),
            start_tag: None,
            observing: true,
            nations,
            factions: Vec::new(),
        }
    }

    fn label(s: &Save) -> String {
        context(s, &s.nations["NCR"], (2279, 2), false, 1, None)
    }

    #[test]
    fn dormant_split_war_and_resolution() {
        let mut s = fixture();
        assert_eq!(label(&s), "no recorded war");
        s.nations["D08"].economy.assets.states = 4.;
        assert!(label(&s).contains("shared origin"));
        s.nations["D08"].opponents.push(("NCR".into(), Some(true)));
        s.nations["NCR"].opponents.push(("D08".into(), Some(false)));
        assert_eq!(label(&s), "civil war");
        s.nations["NCR"].opponents.clear();
        s.nations["D08"].opponents.clear();
        s.nations["D08"].economy.assets.states = 0.;
        assert_eq!(label(&s), "no recorded war");
    }

    #[test]
    fn war_scores_follow_each_side() {
        let mut s = fixture();
        read_wars("\n\t\t\t\t\twar_relation={\n\t\t\t\t\t\tfirst=\"BOS\"\n\t\t\t\t\t\tsecond=\"NCR\"\n\t\t\t\t\t\tstart_date=\"2278.1.1.1\"\n\t\t\t\t\t\tfirst_casualties=140\n\t\t\t\t\t\tsecond_casualties=80\n\t\t\t\t\t\twar_score_first_vs_second={\n\t\t\t\t\t\t\tfirst=\"BOS\"\n\t\t\t\t\t\t\tequipment_damage=813.27\n\t\t\t\t\t\t\tprovince_capture=167.8\n\t\t\t\t\t\t\tcaptured_provinces={\n710 2245 9306 }\n\t\t\t\t\t\t}\n\t\t\t\t\t\twar_score_second_vs_first={\n\t\t\t\t\t\t\tfirst=\"NCR\"\n\t\t\t\t\t\t\tequipment_damage=711.5\n\t\t\t\t\t\t\tprovince_capture=0\n\t\t\t\t\t\t}\n\t\t\t\t\t\tthreat=0.01\n\t\t\t\t\t\tfirst_was_instigator=yes\n\t\t\t\t\t}", &mut s.nations);
        let bos = &s.nations["BOS"].relations["NCR"];
        assert_eq!(bos.equipment_damage, Some((813.27, 711.5)));
        assert_eq!(bos.captured, Some((3, 0)));
        let ncr = &s.nations["NCR"].relations["BOS"];
        assert_eq!(ncr.equipment_damage, Some((711.5, 813.27)));
        assert_eq!(ncr.captured, Some((0, 3)));
    }

    #[test]
    fn reverse_war_and_surrender() {
        let mut s = fixture();
        read_wars("\n\t\t\t\t\twar_relation={\n\t\t\t\t\t\tfirst=\"BOS\"\n\t\t\t\t\t\tsecond=\"NCR\"\n\t\t\t\t\t\tfirst_was_instigator=yes\n\t\t\t\t\t\tstart_date=\"2278.1.1.1\"\n\t\t\t\t\t\tfirst_casualties=140\n\t\t\t\t\t\tsecond_casualties=80\n\t\t\t\t\t}",&mut s.nations);
        assert_eq!(label(&s), "defensive");
        assert_eq!(s.nations["NCR"].relations["BOS"].inflicted, Some(140));
        assert_eq!(s.nations["BOS"].relations["NCR"].inflicted, Some(80));
        assert_eq!(s.nations["BOS"].opponents[0].1, Some(true));
        assert_eq!(s.nations["BOS"].relations["NCR"].equipment_damage, None);
        s.nations["NCR"].last_surrender = Some("2278.11.1.1".into());
        assert!(label(&s).contains("recent surrender"));
    }

    #[test]
    fn recovery_uses_observed_month() {
        let s = fixture();
        let at = |m| context(&s, &s.nations["NCR"], (2279, m), false, 1, Some((2278, 11)));
        assert!(at(2).contains("within 3"));
        assert!(at(5).contains("4-6"));
        assert!(at(11).contains("7-12"));
        assert_eq!(at(12), "no recorded war");
    }
}

#[cfg(test)]
mod field_tests {
    use super::*;
    use crate::pdx::parse_text;
    #[test]
    fn saved_division_modifiers_and_shortages() {
        let model = crate::field::Model::load().unwrap();
        let body="\n\t\ttechnology={\n\t\t\ttechnologies={\n\t\t\t\tunit_training_tech_4={\n\t\t\t\t\tlevel=1\n\t\t\t\t}\n\t\t\t\tgrand_assault_doctrine={\n\t\t\t\t\tlevel=1\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t\tpolitics={\n\t\t\tideas={\n\t\t\t\tCOM_sixth_brigade\n\t\t\t}\n\t\t}\n";
        let mut n = SavedNation::parse("COM".into(), body, &IndexMap::new(), &IndexMap::new());
        let block = parse_text("regiments = { infantry = 1 }", "test", None).unwrap();
        let template = Arc::new(SavedTemplate {
            id: 1,
            key_id: "1".into(),
            name: "line".into(),
            owner: None,
            role: None,
            obsolete: false,
            division: Division::new(&block),
        });
        n.divisions.push((template.clone(), 1));
        n.readiness.fielded.push(Fielded {
            last_combat: None,
            location: None,
            identity: String::new(),
            men: 25.,
            template,
            staffing: 1.,
            gear: vec![("infantry_equipment".into(), "melee_equipment_2".into(), 25.)],
            experience: None,
            organisation: None,
            supply: None,
            fuel: None,
        });
        let gear = model.estimate(&n, 0).unwrap();
        let tech = model.estimate(&n, 1).unwrap();
        let doctrine = model.estimate(&n, 2).unwrap();
        let ideas = model.estimate(&n, 3).unwrap();
        assert!(gear.soft > 0.);
        assert!(tech.org > gear.org);
        assert!(doctrine.breakthrough > tech.breakthrough);
        assert!((ideas.soft / doctrine.soft - 1.05).abs() < 1e-6);
        n.readiness.fielded[0].gear[0].2 = 12.5;
        assert!((model.estimate(&n, 3).unwrap().soft / ideas.soft - 0.5).abs() < 1e-6);
        n.readiness.fielded[0].gear.push((
            "infantry_equipment".into(),
            "infantry_equipment_1".into(),
            12.5,
        ));
        let mixed = model.estimate(&n, 3).unwrap();
        n.readiness.fielded[0].gear[0].1 = "infantry_equipment_1".into();
        let guns = model.estimate(&n, 3).unwrap();
        assert!((guns.soft - ideas.soft).abs() > 0.01);
        assert!((mixed.soft - (guns.soft + ideas.soft) / 2.).abs() < 1e-6);
    }
}
