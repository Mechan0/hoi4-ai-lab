//! Why a template's conditions can turn off again: which flags get cleared, which facts can change.

use super::*;

fn flag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(set|clr)_country_flag\s*=\s*(?:\{\s*flag\s*=\s*)?([A-Za-z0-9_@\[\]\.]+)")
            .unwrap()
    })
}

/// Which country flags get set and cleared anywhere in the mod.
pub struct FlagUse {
    set: HashSet<String>,
    cleared: HashSet<String>,
}

impl FlagUse {
    pub fn scan() -> Self {
        let mut set = HashSet::new();
        let mut cleared = HashSet::new();
        for file in crate::files::mod_texts().iter() {
            for cap in flag_re().captures_iter(&file.text) {
                let target = if &cap[1] == "set" {
                    &mut set
                } else {
                    &mut cleared
                };
                target.insert(cap[2].to_string());
            }
        }
        Self { set, cleared }
    }
}

/// Why a condition might stop holding once it holds. `numeric` is true for game-state
/// numbers, which can go up and down again.
pub struct Reason {
    pub text: String,
    pub numeric: bool,
}

fn fact_reasons(f: &Fact, flags: &FlagUse, out: &mut Vec<Reason>) {
    let value = f.value.clone().unwrap_or_default();
    let shown = if f.value.is_some() {
        format!("{} {} {}", f.key, f.op, value)
    } else {
        f.id.clone()
    };
    let shown = if f.positive {
        shown
    } else {
        format!("NOT {shown}")
    };
    match f.key.as_str() {
        // techs are never taken away, so only lacking one can change, and only if a nation
        // can gain it during the game.
        "has_tech" => {
            if !f.positive && crate::unlocks::Unlocks::get().can_gain(&value) {
                out.push(Reason {
                    text: format!("{shown} (turns off once researched)"),
                    numeric: false,
                });
            }
        }
        // the date only goes forward, so only a date it must be before can pass.
        "date" => {
            let rising = (f.op == ">" || f.op == ">=") == f.positive;
            if !rising {
                out.push(Reason {
                    text: format!("{shown} (turns off on that date)"),
                    numeric: false,
                });
            }
        }
        "has_country_flag" if f.value.is_some() => {
            let (list, how) = if f.positive {
                (&flags.cleared, "is cleared")
            } else {
                (&flags.set, "gets set")
            };
            if list.contains(&value) {
                out.push(Reason {
                    text: format!("{shown} ({value} {how} somewhere)"),
                    numeric: false,
                });
            }
        }
        key if SAFE_KEYS.contains(&key) => {}
        _ => out.push(Reason {
            text: shown,
            numeric: true,
        }),
    }
}

/// Why a condition might stop holding once it holds. Every part counts, in an OR too: the
/// branch a nation holds it through may be the one that turns off, even when another branch
/// would stay true for a nation that held that one.
pub fn reasons(condition: &Condition, flags: &FlagUse) -> Vec<Reason> {
    let mut out = Vec::new();
    let mut stack = vec![condition];
    while let Some(c) = stack.pop() {
        match c {
            Condition::And(parts) | Condition::Or(parts) => stack.extend(parts.iter()),
            Condition::Fact(f) => fact_reasons(f, flags, &mut out),
        }
    }
    let mut seen = HashSet::new();
    out.retain(|r| seen.insert(r.text.clone()));
    out
}
