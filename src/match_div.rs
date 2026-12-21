//! How the game scores a division against an AI template.
//!
//! Measured in game with `imgui show ai_templates`:
//! match = 1 - (sum over the target's listed types of |have - want|) / (items in the target).
//! Battalions and support companies count 1 each. Types the target doesn't list don't count;
//! extra of a listed type does.

use std::collections::HashSet;
use std::fmt;

use indexmap::IndexMap;

use crate::pdx::Block;

pub fn clean_num(n: f64) -> f64 {
    if n == 0.0 {
        0.0
    } else {
        n
    }
}

fn total(units: &IndexMap<String, f64>) -> f64 {
    units.values().sum()
}

fn count_units(block: &Block) -> IndexMap<String, f64> {
    let mut units = IndexMap::new();
    for node in &block.nodes {
        let inc = if node.is_block() {
            1.0
        } else {
            node.as_text()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        *units.entry(node.key.clone()).or_insert(0.0) += inc;
    }
    units
}

/// The battalions and support companies of a division or a template.
#[derive(Debug, Clone)]
pub struct Division {
    pub regiments: IndexMap<String, f64>,
    pub support: IndexMap<String, f64>,
    pub units: IndexMap<String, f64>,
}

impl Division {
    pub fn new(template: &Block) -> Self {
        let regiments = count_units(&template.get_block("regiments"));
        let support = count_units(&template.get_block("support"));
        let mut units = regiments.clone();
        for (unit, number) in &support {
            *units.entry(unit.clone()).or_insert(0.0) += *number;
        }
        Self {
            regiments,
            support,
            units,
        }
    }

    /// The part of this the nation can build: units outside `unlocked` left out.
    pub fn buildable(&self, unlocked: &HashSet<String>) -> Self {
        let keep = |units: &IndexMap<String, f64>| -> IndexMap<String, f64> {
            units
                .iter()
                .filter(|(unit, _)| unlocked.contains(*unit))
                .map(|(unit, &n)| (unit.clone(), n))
                .collect()
        };
        Self {
            regiments: keep(&self.regiments),
            support: keep(&self.support),
            units: keep(&self.units),
        }
    }

    pub fn shares_units_with(&self, other: &Division) -> bool {
        self.units.keys().any(|u| other.units.contains_key(u))
    }

    /// The units this has that the other one lacks.
    pub fn without(&self, other: &Division) -> IndexMap<String, f64> {
        let mut extra = IndexMap::new();
        for (unit, &number) in &self.units {
            let left = number - other.units.get(unit).copied().unwrap_or(0.0);
            if left > 0.0 {
                extra.insert(unit.clone(), left);
            }
        }
        extra
    }
}

impl fmt::Display for Division {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&list_units(&self.units))
    }
}

pub fn list_units(units: &IndexMap<String, f64>) -> String {
    units
        .iter()
        .map(|(unit, &number)| format!("{} {unit}", clean_num(number)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 1 is identical, and it can be negative when the division has more than twice what the target
/// asks for of a listed type. Unlisted battalion and support types don't affect the score.
pub fn match_score(division: &Division, target: &Division) -> f64 {
    let target_support: f64 = target.support.values().sum();
    let denom = total(&target.regiments) + target_support;
    if denom == 0.0 {
        return 0.0;
    }
    let mut diff = 0.0;
    for (unit, &wanted) in &target.regiments {
        let has = division.regiments.get(unit).copied().unwrap_or(0.0);
        diff += (has - wanted).abs();
    }
    for (unit, &wanted) in &target.support {
        let has = division.support.get(unit).copied().unwrap_or(0.0);
        diff += (has - wanted).abs();
    }
    1.0 - diff / denom
}

/// The higher of the two directions, for comparing two templates.
pub fn alike(first: &Division, second: &Division) -> f64 {
    match_score(first, second).max(match_score(second, first))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdx::parse_text;

    fn div(script: &str) -> Division {
        Division::new(&parse_text(script, "test", None).unwrap())
    }

    #[test]
    fn matches_measured_sky_panel_scores() {
        let target = div("regiments = { infantry = 9 }
             support = { anti_tank_company = 1 demolitions_support = 1 }");
        // Reavers: 5 infantry + unlisted fireteam_support -> 5/11
        let reavers = div("regiments = { infantry = 5 } support = { fireteam_support = 1 }");
        assert!((match_score(&reavers, &target) - 5.0 / 11.0).abs() < 1e-9);

        // T_demo: 5 infantry + fireteam_support + demolitions_support -> 6/11
        let t_demo = div("regiments = { infantry = 5 }
             support = { fireteam_support = 1 demolitions_support = 1 }");
        assert!((match_score(&t_demo, &target) - 6.0 / 11.0).abs() < 1e-9);

        // T_inf11: 11 infantry (2 extra of a listed battalion) + fireteam_support -> 7/11
        let t_inf11 = div("regiments = { infantry = 11 } support = { fireteam_support = 1 }");
        assert!((match_score(&t_inf11, &target) - 7.0 / 11.0).abs() < 1e-9);

        // T_unl: 5 infantry + 1 unlisted demolitions_infantry + fireteam_support -> still 5/11
        let t_unl = div("regiments = { infantry = 5 demolitions_infantry = 1 }
             support = { fireteam_support = 1 }");
        assert!((match_score(&t_unl, &target) - 5.0 / 11.0).abs() < 1e-9);
    }
}
