//! Reads the AI_STATE, AI_PLAN and AI_CHAIN lines the mod writes to game.log each month
//! while ai_decision_logging is set.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::files::read_latin1;
use crate::match_div::clean_num;
use crate::run::RunInfo;

/// The yes or no parts of an AI_STATE line, in the order they are worth reading.
const REASONS: &[&str] = &[
    "stopped",
    "reserving",
    "cannot_expand",
    "shortage",
    "broke",
    "converting",
    "conversion_started",
    "war",
];
/// The parts of an AI_PLAN line that are numbers rather than yes or no.
const PLAN_NUMBERS: &[&str] = &["factories", "xp"];
/// A nation that hasn't grown for this many months at the end counts as stalled.
const STALLED_MONTHS: f64 = 6.0;
const NATIONS_SHOWN: usize = 30;
const MONTHS_SHOWN: usize = 36;

type KvMap = IndexMap<String, f64>;

pub struct MonthEntry {
    pub date: String,
    state: Option<KvMap>,
    plan: Option<KvMap>,
    /// The budget inputs and the triggers the template chains gate on.
    pub chain: Option<KvMap>,
}

/// Log lines can carry more than one [time][game date], such as [23:41:02][2275.02.01.12]; the last
/// one is when it was written.
fn log_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\[(\d{4})\.(\d\d)\.\d\d\.\d\d\]: AI_(STATE|PLAN|CHAIN) ([A-Z][A-Z0-9]{2}) (.*)$",
        )
        .unwrap()
    })
}

fn value_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\w+)=(-?[\d.]+)").unwrap())
}

pub fn log_of(saves: &[PathBuf]) -> PathBuf {
    saves[0]
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("user")
        .join("logs")
        .join("game.log")
}

fn values_in(text: &str) -> KvMap {
    let mut map = IndexMap::new();
    for cap in value_re().captures_iter(text) {
        if let Ok(val) = cap[2].parse::<f64>() {
            map.insert(cap[1].to_string(), clean_num(val));
        }
    }
    map
}

fn get_val(kv: &KvMap, key: &str) -> f64 {
    kv.get(key).copied().unwrap_or(0.0)
}

/// Every nation's months, oldest first, each with what its AI_STATE and AI_PLAN lines said.
pub fn read_months(file: &Path) -> IndexMap<String, Vec<MonthEntry>> {
    let mut nations: IndexMap<String, Vec<MonthEntry>> = IndexMap::new();
    let Ok(text) = read_latin1(file) else {
        return nations;
    };
    let re = log_line_re();
    for line in text.lines() {
        let Some(cap) = re.captures(line) else {
            continue;
        };
        let date = format!("{}.{}", &cap[1], &cap[2]);
        let kind = &cap[3];
        let tag = cap[4].to_string();
        let rest = &cap[5];

        let months = nations.entry(tag).or_default();
        if months.last().map(|m| m.date.as_str()) != Some(date.as_str()) {
            months.push(MonthEntry {
                date,
                state: None,
                plan: None,
                chain: None,
            });
        }
        let last = months.last_mut().unwrap();
        match kind {
            "STATE" => last.state = Some(values_in(rest)),
            "PLAN" => last.plan = Some(values_in(rest)),
            _ => last.chain = Some(values_in(rest)),
        }
    }
    nations
}

fn reasons_of(state: &KvMap) -> String {
    let reasons: Vec<&str> = REASONS
        .iter()
        .copied()
        .filter(|&r| get_val(state, r) == 1.0)
        .collect();
    if reasons.is_empty() {
        "none of ours".to_string()
    } else {
        reasons.join(", ")
    }
}

/// The plan flags that are on.
fn plan_of(plan: Option<&KvMap>) -> Vec<&str> {
    let Some(plan) = plan else {
        return Vec::new();
    };
    plan.iter()
        .filter(|(k, &v)| !PLAN_NUMBERS.contains(&k.as_str()) && v == 1.0)
        .map(|(k, _)| k.as_str())
        .collect()
}

fn describe_state(state: &KvMap) -> String {
    format!(
        "{} divisions (peak {}), manpower {}k, queue {}, weapons {}%, caps {} ({} a quarter)",
        get_val(state, "divisions"),
        get_val(state, "peak"),
        get_val(state, "manpower_k"),
        get_val(state, "queue"),
        get_val(state, "weapons"),
        get_val(state, "caps"),
        get_val(state, "caps_net"),
    )
}

fn describe_plan(plan: Option<&KvMap>) -> String {
    let Some(p) = plan else {
        return "no AI_PLAN line".to_string();
    };
    let flags = plan_of(Some(p));
    let flags_str = if flags.is_empty() {
        "nothing set".to_string()
    } else {
        flags.join(", ")
    };
    format!(
        "{} factories, {} army xp, {flags_str}",
        get_val(p, "factories"),
        get_val(p, "xp"),
    )
}

/// What was switched on and off since the month before.
fn plan_changes(before: Option<&KvMap>, now: Option<&KvMap>) -> Vec<String> {
    let was = plan_of(before);
    let is = plan_of(now);
    let mut changes = Vec::new();
    for key in &is {
        if !was.contains(key) {
            changes.push(format!("+{key}"));
        }
    }
    for key in &was {
        if !is.contains(key) {
            changes.push(format!("-{key}"));
        }
    }
    changes
}

fn stalled_nations(nations: &IndexMap<String, Vec<MonthEntry>>) -> Vec<String> {
    let mut stalled: Vec<(&String, &MonthEntry)> = nations
        .iter()
        .filter_map(|(tag, months)| {
            let last = months.last()?;
            let state = last.state.as_ref()?;
            if get_val(state, "months_flat") >= STALLED_MONTHS {
                Some((tag, last))
            } else {
                None
            }
        })
        .collect();

    stalled.sort_by(|a, b| {
        let af = get_val(a.1.state.as_ref().unwrap(), "months_flat");
        let bf = get_val(b.1.state.as_ref().unwrap(), "months_flat");
        bf.total_cmp(&af)
    });

    let end_date = stalled
        .first()
        .map(|(_, last)| last.date.as_str())
        .unwrap_or("the end");

    let mut lines = vec![format!(
        "Not growing for {} months or more at {end_date}:",
        clean_num(STALLED_MONTHS)
    )];

    for (tag, last) in stalled.iter().take(NATIONS_SHOWN) {
        let state = last.state.as_ref().unwrap();
        lines.push(format!(
            "   {tag}  flat {} months: {}",
            get_val(state, "months_flat"),
            describe_state(state)
        ));
        lines.push(format!("        checks: {}", reasons_of(state)));
        lines.push(format!(
            "        plan: {}",
            describe_plan(last.plan.as_ref())
        ));
    }
    if stalled.len() > NATIONS_SHOWN {
        lines.push(format!("   and {} more", stalled.len() - NATIONS_SHOWN));
    }
    if stalled.is_empty() {
        lines.push("   none".to_string());
    }
    lines
}

fn nation_months(months: &[MonthEntry]) -> Vec<String> {
    let mut lines = vec![format!(
        "   plan at {}: {}",
        months[0].date,
        describe_plan(months[0].plan.as_ref())
    )];
    let cutoff = months.len().saturating_sub(MONTHS_SHOWN);
    for (index, entry) in months.iter().enumerate() {
        if index > 0 {
            let changes = plan_changes(months[index - 1].plan.as_ref(), entry.plan.as_ref());
            if !changes.is_empty() {
                lines.push(format!(
                    "   {}  plan changed: {}",
                    entry.date,
                    changes.join(" ")
                ));
            }
        }
        if index >= cutoff {
            if let Some(state) = entry.state.as_ref() {
                let flat_str = format!("{}", get_val(state, "months_flat"));
                lines.push(format!(
                    "   {}  flat {:>2}  {}  [{}]",
                    entry.date,
                    flat_str,
                    describe_state(state),
                    reasons_of(state)
                ));
            }
        }
    }
    if let Some(last) = months.last() {
        lines.push(format!(
            "   plan at {}: {}",
            last.date,
            describe_plan(last.plan.as_ref())
        ));
    }
    lines
}

/// What the logs of each run say, for every stalled nation or month by month for one.
pub fn read_decisions(runs: &[RunInfo], tag: Option<&str>) -> Vec<String> {
    let mut lines = Vec::new();
    let tag_clean = tag.filter(|t| !t.is_empty());
    for r in runs {
        let nations = read_months(&log_of(&r.saves));
        lines.push(format!("Run {}", r.run));
        if nations.is_empty() {
            lines.push(
                "   No AI_STATE lines in its game.log: it ran before logging was added, or ai_logging.1 never fired"
                    .to_string(),
            );
        } else if let Some(t) = tag_clean {
            if let Some(months) = nations.get(t) {
                lines.extend(nation_months(months));
            } else {
                lines.push(format!("   {t} wrote nothing: it was gone, or the player"));
            }
        } else {
            lines.extend(stalled_nations(&nations));
        }
        lines.push(String::new());
    }
    lines
}
