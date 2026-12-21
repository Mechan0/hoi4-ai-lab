//! Combat width of divisions, and techs that change the width of battalions.
//!
//! Techs change width with blocks named after a unit or a unit category, such as
//! `infantry = { combat_width = -0.2 }`. Whether such a value adds to the width (2 - 0.2 = 1.8)
//! or scales it (2 x 0.8 = 1.6) isn't tested yet, so both are given when they differ: the
//! first number if it adds, the one after "or" if it scales.

use std::collections::HashMap;

use indexmap::IndexMap;

use crate::files::{in_mod, list_files};
use crate::match_div::{clean_num, Division};
use crate::pdx::parse;

/// Frontages in OWB: 80 to start, 20 more for each extra direction of attack.

pub struct Widths {
    width: HashMap<String, f64>,
    categories: HashMap<String, Vec<String>>,
    /// unit -> its `group`: battalions of different groups can't share a column
    groups: HashMap<String, String>,
    /// unit -> its `max_organisation`
    org: HashMap<String, f64>,
    /// tech -> (unit or category, change)
    techs: IndexMap<String, Vec<(String, f64)>>,
}

impl Widths {
    pub fn load() -> Self {
        let mut width = HashMap::new();
        let mut categories = HashMap::new();
        let mut groups = HashMap::new();
        let mut org = HashMap::new();
        for file in list_files(&in_mod(&["common", "units"])) {
            let Ok(root) = parse(&file, None) else {
                continue;
            };
            let units = root.get_block("sub_units");
            for node in &units.nodes {
                let Some(b) = node.as_block() else { continue };
                if let Some(o) = b
                    .get("max_organisation")
                    .and_then(|o| o.parse::<f64>().ok())
                {
                    org.insert(node.key.clone(), o);
                }
                if let Some(g) = b.get("group") {
                    groups.insert(node.key.clone(), g.to_string());
                }
                if let Some(w) = b.get("combat_width").and_then(|w| w.parse::<f64>().ok()) {
                    width.insert(node.key.clone(), w);
                }
                categories.insert(
                    node.key.clone(),
                    b.get_block("categories")
                        .nodes
                        .iter()
                        .filter_map(|n| n.as_text().map(str::to_string))
                        .chain(
                            b.get_block("categories")
                                .keys()
                                .into_iter()
                                .map(str::to_string),
                        )
                        .collect(),
                );
            }
        }
        let mut techs: IndexMap<String, Vec<(String, f64)>> = IndexMap::new();
        for file in list_files(&in_mod(&["common", "technologies"])) {
            let Ok(root) = parse(&file, None) else {
                continue;
            };
            let all = root.get_block("technologies");
            for tech in &all.nodes {
                let Some(b) = tech.as_block() else { continue };
                for part in &b.nodes {
                    let Some(pb) = part.as_block() else { continue };
                    if let Some(change) = pb.get("combat_width").and_then(|w| w.parse::<f64>().ok())
                    {
                        techs
                            .entry(tech.key.clone())
                            .or_default()
                            .push((part.key.clone(), change));
                    }
                }
            }
        }
        Self {
            width,
            categories,
            groups,
            org,
            techs,
        }
    }

    /// The division's organisation before techs, doctrines and leaders: the average of its
    /// battalions' and support companies' `max_organisation`.
    pub fn org(&self, division: &Division) -> f64 {
        let (mut sum, mut n) = (0.0, 0.0);
        for (unit, count) in division.regiments.iter().chain(division.support.iter()) {
            sum += self.org.get(unit).copied().unwrap_or(0.0) * count;
            n += count;
        }
        if n > 0.0 {
            sum / n
        } else {
            0.0
        }
    }

    /// How many columns of the division designer these battalions take: each group needs
    /// whole columns of `MAX_DIVISION_BRIGADE_HEIGHT`, as a column can't mix groups. A unit
    /// without a group is counted as a group of its own.
    pub fn columns<'a>(&self, battalions: impl IntoIterator<Item = (&'a String, &'a f64)>) -> f64 {
        let height = crate::defines::Defines::get().num("NMilitary.MAX_DIVISION_BRIGADE_HEIGHT");
        let mut per_group: HashMap<&str, f64> = HashMap::new();
        for (unit, n) in battalions {
            let g = self
                .groups
                .get(unit)
                .map(String::as_str)
                .unwrap_or(unit.as_str());
            *per_group.entry(g).or_default() += n;
        }
        per_group.values().map(|n| (n / height).ceil()).sum()
    }

    /// Each group's battalions, such as `special_forces_group 8, infantry 4`, for messages.
    pub fn by_group<'a>(
        &self,
        battalions: impl IntoIterator<Item = (&'a String, &'a f64)>,
    ) -> String {
        let mut per_group: IndexMap<&str, f64> = IndexMap::new();
        for (unit, n) in battalions {
            let g = self
                .groups
                .get(unit)
                .map(String::as_str)
                .unwrap_or(unit.as_str());
            *per_group.entry(g).or_default() += n;
        }
        per_group
            .iter()
            .map(|(g, n)| format!("{g} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn unit_width(&self, unit: &str) -> f64 {
        self.width.get(unit).copied().unwrap_or(0.0)
    }

    /// Loaded once and shared.
    pub fn get() -> &'static Widths {
        static ONE: std::sync::OnceLock<Widths> = std::sync::OnceLock::new();
        ONE.get_or_init(Widths::load)
    }

    /// One battalion's width, 2 when the unit files don't say.
    pub fn unit(&self, name: &str) -> f64 {
        self.width.get(name).copied().unwrap_or(2.0)
    }

    /// The width of the division's battalions (support companies take none).
    pub fn of(&self, division: &Division) -> f64 {
        division
            .regiments
            .iter()
            .map(|(u, n)| n * self.unit_width(u))
            .sum()
    }

    fn change_for(&self, tech: &str, unit: &str) -> f64 {
        let cats = self.categories.get(unit);
        self.techs
            .get(tech)
            .into_iter()
            .flatten()
            .filter(|(target, _)| target == unit || cats.is_some_and(|c| c.contains(target)))
            .map(|(_, c)| c)
            .sum()
    }

    /// Width with these techs, (if the change adds, if it scales).
    pub fn with(&self, division: &Division, techs: &[&str]) -> (f64, f64) {
        let mut added = 0.0;
        let mut scaled = 0.0;
        for (unit, n) in &division.regiments {
            let base = self.unit_width(unit);
            let change: f64 = techs.iter().map(|t| self.change_for(t, unit)).sum();
            added += n * (base + change).max(0.0);
            scaled += n * (base * (1.0 + change)).max(0.0);
        }
        (added, scaled)
    }

    /// Techs that change the width of any battalion in the division.
    pub fn techs_for(&self, division: &Division) -> Vec<&str> {
        self.techs
            .keys()
            .filter(|t| {
                division
                    .regiments
                    .keys()
                    .any(|u| self.change_for(t, u) != 0.0)
            })
            .map(String::as_str)
            .collect()
    }

    /// The division's width and how it fills frontages, then each tech that changes it:
    /// "tech 18.2 (-13.7% on 80)" when the change adds, "or 16.4 (-2.5%)" when it scales.
    pub fn describe(&self, division: &Division) -> Vec<String> {
        let base = self.of(division);
        let mut lines = vec![format!(
            "{} wide: {}",
            clean_num(round2(base)),
            fill_text(base)
        )];
        let mut changed = Vec::new();
        for tech in self.techs_for(division) {
            let (added, scaled) = self.with(division, &[tech]);
            let mut text = format!(
                "{tech} {} ({})",
                clean_num(round2(added)),
                penalty_80(added)
            );
            if (added - scaled).abs() >= 0.01 {
                text.push_str(&format!(
                    " or {} ({})",
                    clean_num(round2(scaled)),
                    penalty_80(scaled)
                ));
            }
            changed.push(text);
        }
        if !changed.is_empty() {
            lines.push(format!("with: {}", changed.join("; ")));
        }
        lines
    }
}

fn penalty_80(width: f64) -> String {
    let frontage = crate::defines::Defines::get().frontages()[0];
    let (_, p) = fill(width, frontage);
    if p < 0.0005 {
        format!("fills {}", clean_num(frontage))
    } else {
        format!(
            "-{}% on {}",
            clean_num((p * 1000.0).round() / 10.0),
            clean_num(frontage)
        )
    }
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// How many fit each frontage and the over-width penalty, assuming the last division may push
/// the battle over its width (not tested).
pub fn fill(width: f64, frontage: f64) -> (usize, f64) {
    if width <= 0.0 {
        return (0, 0.0);
    }
    let n = (frontage / width - 1e-9).ceil().max(1.0) as usize;
    let over = (n as f64 * width / frontage - 1.0).max(0.0);
    (n, crate::defines::Defines::get().over_width(over))
}

fn fill_text(width: f64) -> String {
    crate::defines::Defines::get()
        .frontages()
        .iter()
        .map(|&f| {
            let (n, penalty) = fill(width, f);
            if penalty < 0.0005 {
                format!("{n} fill {}", clean_num(f))
            } else {
                format!(
                    "{n} in {} at -{}%",
                    clean_num(f),
                    clean_num((penalty * 1000.0).round() / 10.0)
                )
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}
