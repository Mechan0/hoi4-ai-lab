//! The game's defines, read once: the game's own `common/defines/00_defines.lua`, then the
//! mod's files in `common/defines` in name order, each `NDefines.X.Y = ...` replacing what came
//! before, as the game loads them. Everything the tool needs from the defines comes from here,
//! so a changed define changes what the tool checks.

use std::collections::HashMap;
use std::fs;
use std::sync::OnceLock;

use regex::Regex;

use crate::files::in_mod;

pub struct Defines {
    /// `NMilitary.BASE_COMBAT_WIDTH` -> its value as written
    values: HashMap<String, String>,
    /// why the game's own defines couldn't be read, if they couldn't
    pub problem: Option<String>,
}

/// What the game itself sets, for when its folder can't be found: only the defines the tool
/// reads, so a check never silently falls back to a number that's out of date.
const GAME_VALUES: &[(&str, &str)] = &[
    ("NGame.START_DATE", "\"1936.1.1.12\""),
    ("NTechnology.BASE_YEAR_AHEAD_PENALTY_FACTOR", "2"),
    ("NMilitary.COMBAT_OVER_WIDTH_PENALTY", "-1"),
    ("NMilitary.COMBAT_OVER_WIDTH_PENALTY_MAX", "-0.33"),
    ("NMilitary.MAX_DIVISION_BRIGADE_WIDTH", "5"),
    ("NMilitary.MAX_DIVISION_BRIGADE_HEIGHT", "5"),
    ("NMilitary.MAX_DIVISION_SUPPORT_WIDTH", "1"),
    ("NMilitary.MAX_DIVISION_SUPPORT_HEIGHT", "5"),
    ("NCountry.SPECIAL_FORCES_CAP_BASE", "0.05"),
    ("NCountry.SPECIAL_FORCES_CAP_MIN", "24"),
    ("NProduction.MAX_CIV_FACTORIES_PER_LINE", "15"),
    ("NProduction.INFRA_MAX_CONSTRUCTION_COST_EFFECT", "1"),
    ("NProduction.BASE_FACTORY_SPEED", "5"),
    ("NProduction.BASE_FACTORY_SPEED_MIL", "3.5"),
    ("NAI.DIVISION_TEMPLATE_XP_COST_FACTOR", "0.5"),
    ("NAI.DIVISION_MATCH_ROLE_BOOST_FACTOR", "1.2"),
    ("NAI.DIVISION_DESIGN_MAX_FAILED_DAYS", "60"),
    ("NMilitary.LAND_COMBAT_STR_DICE_SIZE", "2"),
    ("NMilitary.LAND_COMBAT_ORG_DICE_SIZE", "4"),
    ("NMilitary.LAND_COMBAT_STR_ARMOR_ON_SOFT_DICE_SIZE", "2"),
    ("NMilitary.LAND_COMBAT_ORG_ARMOR_ON_SOFT_DICE_SIZE", "6"),
    ("NMilitary.LAND_COMBAT_STR_DAMAGE_MODIFIER", "0.060"),
    ("NMilitary.LAND_COMBAT_ORG_DAMAGE_MODIFIER", "0.053"),
    ("NMilitary.BASE_CHANCE_TO_AVOID_HIT", "90"),
    ("NMilitary.CHANCE_TO_AVOID_HIT_AT_NO_DEF", "60"),
    (
        "NMilitary.PIERCING_THRESHOLDS",
        "{ 1.00, 0.75, 0.50, 0.00 }",
    ),
    (
        "NMilitary.PIERCING_THRESHOLD_DAMAGE_VALUES",
        "{ 1.00, 0.80, 0.65, 0.50 }",
    ),
    ("NMilitary.ARMOR_VS_AVERAGE", "0.4"),
    ("NMilitary.PEN_VS_AVERAGE", "0.4"),
    ("NMilitary.ENGAGEMENT_WIDTH_PER_WIDTH", "2.0"),
    ("NMilitary.DAMAGE_SPLIT_ON_FIRST_TARGET", "0.35"),
    ("NMilitary.REINFORCE_CHANCE", "0.02"),
    ("NMilitary.COMBAT_STACKING_START", "5"),
    ("NMilitary.COMBAT_STACKING_EXTRA", "3"),
    ("NMilitary.COMBAT_STACKING_PENALTY", "-0.02"),
    ("NMilitary.EQUIPMENT_COMBAT_LOSS_FACTOR", "0.70"),
];

impl Defines {
    pub fn get() -> &'static Defines {
        static ONE: OnceLock<Defines> = OnceLock::new();
        ONE.get_or_init(Defines::load)
    }

    fn load() -> Self {
        let mut values: HashMap<String, String> = GAME_VALUES
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let problem = match crate::run::find_game(None) {
            Ok(game) => {
                let path = game.join("common").join("defines").join("00_defines.lua");
                match fs::read(&path) {
                    Ok(bytes) => {
                        read_tables(&String::from_utf8_lossy(&bytes), &mut values);
                        None
                    }
                    Err(e) => Some(format!("can't read {}: {e}", path.display())),
                }
            }
            Err(_) => Some("can't find the game's folder".to_string()),
        };
        let mut files: Vec<_> = fs::read_dir(in_mod(&["common", "defines"]))
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        let line = Regex::new(r"(?m)^\s*NDefines\.(\w+)\.(\w+)\s*=\s*([^\n]*)").unwrap();
        let list = Regex::new(r"(?s)^\s*NDefines\.(\w+)\.(\w+)\s*=\s*(\{[^}]*\})").unwrap();
        for f in files {
            let Ok(bytes) = fs::read(&f) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            for c in line.captures_iter(&text) {
                let value = value_of(&c[3]);
                if value.starts_with('{') {
                    let rest = &text[c.get(0).unwrap().start()..];
                    if let Some(l) = list.captures(rest) {
                        values.insert(format!("{}.{}", &l[1], &l[2]), without_comments(&l[3]));
                    }
                } else {
                    values.insert(format!("{}.{}", &c[1], &c[2]), value);
                }
            }
        }
        Self { values, problem }
    }

    /// A number, such as `num("NMilitary.BASE_COMBAT_WIDTH")`.
    pub fn num(&self, key: &str) -> f64 {
        self.values
            .get(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| panic!("define {key} isn't a number, or isn't read"))
    }

    /// A list of numbers, such as `list("NMilitary.PIERCING_THRESHOLDS")`.
    pub fn list(&self, key: &str) -> Vec<f64> {
        let value = self
            .values
            .get(key)
            .unwrap_or_else(|| panic!("define {key} isn't read"));
        value
            .trim_end_matches(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .trim_matches(|c| c == '{' || c == '}' || char::is_whitespace(c))
            .split([',', ' ', '\t'])
            .filter(|v| !v.is_empty())
            .map(|v| {
                v.parse()
                    .unwrap_or_else(|_| panic!("define {key} has {v}, which isn't a number"))
            })
            .collect()
    }

    /// Text without its quotes, such as the start date.
    pub fn text(&self, key: &str) -> String {
        self.values
            .get(key)
            .map(|v| v.trim_matches('"').to_string())
            .unwrap_or_else(|| panic!("define {key} isn't read"))
    }

    /// The year the game starts.
    pub fn start_year(&self) -> f64 {
        let date = self.text("NGame.START_DATE");
        date.split('.')
            .next()
            .and_then(|y| y.parse().ok())
            .unwrap_or(0.0)
    }

    /// The two frontages a division meets most: a battle's width, and that with one more
    /// direction attacking. The game takes them from the terrain (`combat_width` and
    /// `combat_support_width`), so these are the most common land terrain's.
    pub fn frontages(&self) -> [f64; 2] {
        static ONE: OnceLock<[f64; 2]> = OnceLock::new();
        *ONE.get_or_init(terrain_frontages)
    }

    /// The width that fills both frontages exactly, 20 for 80 and 100.
    pub fn even_width(&self) -> f64 {
        let [a, b] = self.frontages();
        let (mut x, mut y) = (a.round() as i64, b.round() as i64);
        while y != 0 {
            (x, y) = (y, x % y);
        }
        x.max(1) as f64
    }

    /// The penalty for a battle that's this fraction over its width: 0.1 is 10% over.
    pub fn over_width(&self, over: f64) -> f64 {
        let per = -self.num("NMilitary.COMBAT_OVER_WIDTH_PENALTY");
        let max = -self.num("NMilitary.COMBAT_OVER_WIDTH_PENALTY_MAX");
        (over * per).min(max)
    }

    /// How many battalions a division can have.
    pub fn max_battalions(&self) -> f64 {
        self.num("NMilitary.MAX_DIVISION_BRIGADE_WIDTH")
            * self.num("NMilitary.MAX_DIVISION_BRIGADE_HEIGHT")
    }

    /// How many support companies a division can have.
    pub fn max_support(&self) -> f64 {
        self.num("NMilitary.MAX_DIVISION_SUPPORT_WIDTH")
            * self.num("NMilitary.MAX_DIVISION_SUPPORT_HEIGHT")
    }
}

/// The commonest `combat_width` and `combat_support_width` among the land terrains in
/// `common/terrain`, as the two frontages.
fn terrain_frontages() -> [f64; 2] {
    let mut counts: HashMap<(i64, i64), usize> = HashMap::new();
    for file in crate::files::list_files(&in_mod(&["common", "terrain"])) {
        let Ok(root) = crate::pdx::parse(&file, None) else {
            continue;
        };
        for t in &root.get_block("categories").nodes {
            let Some(b) = t.as_block() else { continue };
            let width = b.get("combat_width").and_then(|v| v.parse::<f64>().ok());
            let support = b
                .get("combat_support_width")
                .and_then(|v| v.parse::<f64>().ok());
            if let (Some(w), Some(s)) = (width, support) {
                *counts
                    .entry((w.round() as i64, s.round() as i64))
                    .or_default() += 1;
            }
        }
    }
    match counts.into_iter().max_by_key(|(k, n)| (*n, *k)) {
        Some(((w, s), _)) => [w as f64, (w + s) as f64],
        None => panic!("no terrain in common/terrain has combat_width and combat_support_width"),
    }
}

/// The value at the start of what follows `=`: up to a comma, semicolon or comment.
fn value_of(rest: &str) -> String {
    let rest = rest.split("--").next().unwrap_or("");
    let end = rest.find([',', ';']).unwrap_or(rest.len());
    rest[..end].trim().to_string()
}

/// A `{ ... }` list with its `--` comments taken out.
fn without_comments(list: &str) -> String {
    list.lines()
        .map(|l| l.split("--").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The game's file, written as tables: `NGame = { START_DATE = "...", ... }`. A list at the
/// table's own level, such as `PIERCING_THRESHOLDS = { 1.00, ... }`, is kept whole.
fn read_tables(text: &str, values: &mut HashMap<String, String>) {
    let open = Regex::new(r"^(N\w+)\s*=\s*\{").unwrap();
    let entry = Regex::new(r"^\s+(\w+)\s*=\s*(.*)$").unwrap();
    let mut table: Option<String> = None;
    let mut depth = 0usize;
    let mut list: Option<(String, String)> = None;
    for line in text.lines() {
        let code = line.split("--").next().unwrap_or("");
        if let Some(c) = open.captures(code) {
            table = Some(c[1].to_string());
            depth = 1;
            continue;
        }
        let Some(t) = &table else { continue };
        if let Some((key, so_far)) = &mut list {
            so_far.push(' ');
            so_far.push_str(code);
            if code.contains('}') {
                values.insert(key.clone(), so_far.clone());
                list = None;
            }
        } else if depth == 1 {
            if let Some(c) = entry.captures(code) {
                let value = c[2].trim().to_string();
                if value.starts_with('{') {
                    let key = format!("{t}.{}", &c[1]);
                    if value.contains('}') {
                        values.insert(key, value);
                    } else {
                        list = Some((key, value));
                    }
                } else {
                    values.insert(format!("{t}.{}", &c[1]), value_of(&value));
                }
            }
        }
        depth += code.matches('{').count();
        depth = depth.saturating_sub(code.matches('}').count());
        if depth == 0 {
            table = None;
        }
    }
}
