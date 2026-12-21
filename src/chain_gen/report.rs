//! The `chains` report, the research report, and the chains part of `check`.

use super::*;

/// `chains`: shows and checks every chain, or one by name, without writing anything.
pub fn show(name: Option<&str>, preview: bool) -> Result<(Vec<String>, bool)> {
    let chains = load()?;
    if chains.is_empty() {
        return Err(Failure(format!(
            "{} has no chains",
            chains_path().display()
        )));
    }
    let config = crate::config::Config::load()?;
    let flags = FlagUse::scan();
    let mut out = Vec::new();
    let mut ok = true;
    let mut found = false;
    for chain in &chains {
        if name.is_some_and(|n| n != chain.name && n != chain.group) {
            continue;
        }
        found = true;
        let mut conflicts = Conflicts::load(&config.focuses())?;
        let report = check_chain(&mut conflicts, chain, true, &flags);
        out.push(format!(
            "Chain {} -> {}{}",
            chain.name,
            chain.group,
            if chain.write {
                " (written by generate)"
            } else {
                " (not written: it has preview_only = yes)"
            }
        ));
        out.extend(report.lines);
        let (research, research_warnings) = research_report(chain);
        out.extend(research);
        out.push(String::new());
        for e in &report.errors {
            out.push(format!("error: {e}"));
        }
        for w in report.warnings.iter().chain(&research_warnings) {
            out.push(format!("warning: {w}"));
        }
        ok &= report.errors.is_empty();
        if preview {
            let path = in_mod(&[
                "scripts",
                "hoi4-ai-lab",
                "preview",
                &format!("{}.txt", chain.group),
            ]);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, render_group(chain, &expand(chain)))?;
            out.push(format!("preview written to {}", path.display()));
        }
        out.push(String::new());
    }
    if !found {
        return Err(Failure(format!(
            "no chain or group called {}",
            name.unwrap_or("")
        )));
    }
    Ok((out, ok))
}

/// For each of the chain's units, from every nation's starting techs: how many have it, how
/// many can research it (and the most techs that takes, with the latest `start_year` on the
/// way), and how many can only be given it. Units no nation can get are warned about.
fn research_report(chain: &Chain) -> (Vec<String>, Vec<String>) {
    use crate::unlocks::{starting_techs, Research, Unlocks};
    static START: std::sync::OnceLock<Vec<(String, HashSet<String>)>> = std::sync::OnceLock::new();
    let start = START.get_or_init(starting_techs);
    let u = Unlocks::get();
    let mut lines = vec![format!(
        "Research, from the starting techs of {} nations (have / can research / only given):",
        start.len()
    )];
    let mut warnings = Vec::new();
    for unit in chain.units() {
        let (mut have, mut research, mut given) = (0, 0, 0);
        let mut deepest = 0;
        let mut latest: Option<f64> = None;
        let mut via = String::new();
        for (_, techs) in start {
            match u.research(&unit, techs) {
                Research::Have => have += 1,
                Research::Path(p, y) => {
                    research += 1;
                    if p.len() > deepest {
                        deepest = p.len();
                        via = p.last().cloned().unwrap_or_default();
                    }
                    latest = match (latest, y) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                }
                Research::Given(_) => given += 1,
                Research::Never => {}
            }
        }
        if have == start.len() {
            continue;
        }
        let mut line = format!("   {unit}: {have} / {research} / {given}");
        if research > 0 {
            line.push_str(&format!(", via {via}, up to {deepest} techs"));
            if let Some(y) = latest {
                let start = crate::defines::Defines::get().start_year();
                let ahead = u.ahead(y, start);
                line.push_str(&format!(", the latest from {y}"));
                if ahead > 0.0 {
                    line.push_str(&format!(
                        " (+{:.0}% ahead of time in {start})",
                        ahead * 100.0
                    ));
                }
            }
        }
        lines.push(line);
        if have == 0 && research == 0 {
            warnings.push(if given > 0 {
                format!(
                    "chain {}: no nation starts with or can research {unit}, it's only given by a focus, event or decision",
                    chain.name
                )
            } else {
                format!("chain {}: nothing researchable or given unlocks {unit}", chain.name)
            });
        }
    }
    (lines, warnings)
}

/// A division's battalions, such as `6 militia, 1 dog_company`.
pub(super) fn describe_units(division: &Division) -> String {
    division
        .regiments
        .iter()
        .chain(division.support.iter())
        .map(|(u, n)| format!("{} {u}", clean_num(*n)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// For `check`: the chains that generate writes, checked against the loaded group.
pub fn check_written(conflicts: &mut Conflicts) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let Ok(chains) = load() else {
        return (
            vec![format!("{} can't be read", chains_path().display())],
            warnings,
        );
    };
    let flags = FlagUse::scan();
    for chain in chains.iter().filter(|c| c.write) {
        let report = check_chain(conflicts, chain, false, &flags);
        errors.extend(report.errors);
        warnings.extend(report.warnings);
    }
    (errors, warnings)
}
