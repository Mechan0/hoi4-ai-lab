//! Checking one chain against the other template groups with the measured match formula.

use super::*;

fn limit_of() -> f64 {
    crate::defines::Defines::get().max_support()
}

fn units_in_mod() -> HashSet<String> {
    let mut units = HashSet::new();
    for file in list_files(&in_mod(&["common", "units"])) {
        if let Ok(block) = parse(&file, None) {
            for unit in block.get_block("sub_units").keys() {
                units.insert(unit.to_string());
            }
        }
    }
    units
}

/// Puts back the group `install` replaced, or takes out the one it added.
fn uninstall(conflicts: &mut Conflicts, chain: &Chain, old: Option<Group>) {
    conflicts.forget_targets();
    let Some(i) = conflicts.groups.iter().position(|g| g.name == chain.group) else {
        return;
    };
    match old {
        Some(group) => conflicts.groups[i] = group,
        None => {
            conflicts.groups.remove(i);
        }
    }
}

/// Puts the chain's group into `conflicts` in place of the one with its name.
pub fn install(conflicts: &mut Conflicts, chain: &Chain, made: &[Made]) -> Option<Group> {
    let node = group_node(chain, made);
    let file = in_mod(&["common", "ai_templates", &format!("{}.txt", chain.group)]);
    let group = Group::from_node(&file, &node, &mut conflicts.logic);
    // ids worked out before point into the old group.
    conflicts.forget_targets();
    match conflicts.groups.iter().position(|g| g.name == chain.group) {
        Some(i) => Some(std::mem::replace(&mut conflicts.groups[i], group)),
        None => {
            conflicts.groups.push(group);
            None
        }
    }
}

fn steps_label(made: &Made) -> String {
    let mut parts = Vec::new();
    if let Some(v) = &made.variant {
        parts.push(v.clone());
    }
    if let Some(l) = &made.line {
        parts.push(l.clone());
    }
    if parts.is_empty() {
        "general".to_string()
    } else {
        parts.join(" ")
    }
}

/// The main unit of a division: the regiment it has most of.
fn main_of(division: &Division) -> Option<&str> {
    let mut top: Option<(&str, f64)> = None;
    for (unit, &n) in &division.regiments {
        if top.map_or(true, |(_, c)| n > c) {
            top = Some((unit.as_str(), n));
        }
    }
    top.map(|(u, _)| u)
}

/// Templates mostly made of one unit whose closest AI template is mostly another, while an AI
/// template for their own unit exists.
pub fn odd_matches(
    conflicts: &Conflicts,
    templates: &[(String, Option<String>, Division)],
) -> Vec<String> {
    let mut out = Vec::new();
    for (label, tag, division) in templates {
        let Some(main) = main_of(division) else {
            continue;
        };
        let mut best: Option<(f64, &Group, &str)> = None;
        let mut own: Option<(f64, &Group, &str)> = None;
        for group in &conflicts.groups {
            if tag.as_deref().is_some_and(|t| !group.allows(t)) {
                continue;
            }
            for target in &group.targets {
                let score = match_score(division, &target.division);
                if best.map_or(true, |(s, _, _)| score > s) {
                    best = Some((score, group, &target.name));
                }
                if main_of(&target.division) == Some(main)
                    && own.map_or(true, |(s, _, _)| score > s)
                {
                    own = Some((score, group, &target.name));
                }
            }
        }
        let (Some((score, group, name)), Some((own_score, own_group, own_name))) = (best, own)
        else {
            continue;
        };
        let best_main = group
            .targets
            .iter()
            .find(|t| t.name == name)
            .and_then(|t| main_of(&t.division));
        if best_main == Some(main) || score <= own_score {
            continue;
        }
        out.push(format!(
            "{label} is mostly {main} but closest to {name} ({}, {}) at {}; the closest {main} template is {own_name} ({}) at {}",
            group.name,
            group.role_name(),
            percent(score),
            own_group.name,
            percent(own_score)
        ));
    }
    out
}

pub struct Report {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Generates a chain and checks it in place of the group with its name. `conflicts` is left as
/// it was found, so each chain is checked against the files, not against the chains before it.
/// With `compare`, also says how it differs from the group it replaces.
pub fn check_chain(
    conflicts: &mut Conflicts,
    chain: &Chain,
    compare: bool,
    flags: &FlagUse,
) -> Report {
    let made = expand(chain);
    let old = install(conflicts, chain, &made);
    let report = check_installed(conflicts, chain, &made, old.as_ref(), compare, flags);
    uninstall(conflicts, chain, old);
    report
}

/// `check_chain` once the chain's group is in place; `old` is the group it replaced.
fn check_installed(
    conflicts: &mut Conflicts,
    chain: &Chain,
    made: &[Made],
    old: Option<&Group>,
    compare: bool,
    flags: &FlagUse,
) -> Report {
    let gi = conflicts
        .groups
        .iter()
        .position(|g| g.name == chain.group)
        .unwrap();
    let mut lines = Vec::new();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let factor = xp_factor();
    let costs = crate::cost::Costs::get();
    let widths = crate::width::Widths::get();
    let mut off_width: Vec<String> = Vec::new();
    let who = format!("chain {}", chain.name);

    // what can turn off again.
    // `always` isn't checked: when it turns off, the nation leaves this unit type, such as
    // converting to another army, rather than going back a step.
    let mut sources: Vec<(String, &Block, bool)> = Vec::new();
    for v in &chain.variants {
        sources.push((format!("variant {}", v.name), &v.when, v.may_revert));
    }
    for l in &chain.lines {
        sources.push((format!("line {}", l.name), &l.when, l.may_revert));
    }
    for s in &chain.steps {
        sources.push((format!("step {}", s.name), &s.when, s.may_revert));
    }
    for o in &chain.options {
        sources.push((format!("option {}", o.name), &o.when, o.may_revert));
    }
    let all = load().unwrap_or_default();
    let mut gate_blocks: Vec<(String, Block, bool)> = Vec::new();
    for s in &chain.steps {
        for (c, st) in &s.after {
            // a line with no `needs` leaves only the steps' own conditions to check.
            let line = chain
                .lines
                .iter()
                .find(|l| l.needs.is_empty())
                .or(chain.lines.first())
                .map(|l| l.name.as_str());
            match gate(&all, c, st, line) {
                Some(nodes) => {
                    lines.push(format!(
                        "step {} waits until {c}'s conditions allow its {st} step",
                        s.name
                    ));
                    // a step the other chain marks may_revert passes that on.
                    let inherited = all
                        .iter()
                        .find(|x| &x.name == c)
                        .and_then(|x| x.steps.iter().position(|y| &y.name == st).map(|at| (x, at)))
                        .is_some_and(|(x, at)| x.steps[..=at].iter().any(|y| y.may_revert));
                    gate_blocks.push((
                        format!("step {} (waiting for {c} {st})", s.name),
                        Block::new(nodes),
                        s.may_revert || inherited,
                    ));
                }
                None => errors.push(format!(
                    "{who}: step {} waits for {c} {st}, which isn't a chain step",
                    s.name
                )),
            }
        }
    }
    for (label, block, may_revert) in &gate_blocks {
        sources.push((label.clone(), block, *may_revert));
    }
    if !chain.unchecked.is_empty() {
        warnings.push(format!(
            "{who}: every template has {}, with nothing to fall back to if it isn't researched. Move it to a later step, or a variant or option, or put the tech in `always` if the chain needs it anyway",
            chain.unchecked.join(", ")
        ));
    }
    for (label, block, may_revert) in &sources {
        let cond = conflicts.logic.conditions(block);
        let found = reasons(&cond, flags);
        if found.is_empty() {
            continue;
        }
        let list: Vec<&str> = found.iter().map(|r| r.text.as_str()).collect();
        let flips = found.iter().any(|r| r.numeric);
        if *may_revert {
            let mut text = format!("{who}: {label} may revert, as marked: {}", list.join(", "));
            if flips {
                text.push_str(
                    ". It can flip back and forth, and each flip is another template change",
                );
            }
            warnings.push(text);
        } else {
            warnings.push(format!(
                "{who}: {label} can turn off again, which sends the AI back: {}. Mark it may_revert = yes if that's intended",
                list.join(", ")
            ));
        }
    }

    // each chain of steps: battalions lost, match and XP.
    let first_of: Vec<&Made> = made
        .iter()
        .filter(|m| m.step == 0 && m.options.is_empty())
        .collect();
    for start in first_of {
        let label = steps_label(start);
        let path: Vec<&Made> = made
            .iter()
            .filter(|m| m.variant == start.variant && m.line == start.line && m.options.is_empty())
            .collect();
        lines.push(String::new());
        lines.push(format!("{label}:"));
        let mut total = 0.0;
        for (i, m) in path.iter().enumerate() {
            let icon = m.icon.map(|n| format!(", icon {n}")).unwrap_or_default();
            let (low, high) = costs.division_ic(&m.division);
            let special = costs.special_in(&m.division);
            let special_text = if special > 0.0 {
                format!(", {} special forces", clean_num(special))
            } else {
                String::new()
            };
            lines.push(format!(
                "   {} {}: {} | {}{icon}",
                chain.steps[m.step].name,
                m.name,
                list_units(&m.division.regiments),
                list_units(&m.division.support)
            ));
            lines.push(format!(
                "      {} to {} IC a division, {} organisation{special_text}",
                clean_num(low.round()),
                clean_num(high.round()),
                clean_num((widths.org(&m.division) * 10.0).round() / 10.0)
            ));
            for w in widths.describe(&m.division) {
                lines.push(format!("      {w}"));
            }
            let base = widths.of(&m.division);
            let step = &chain.steps[m.step];
            let over = |f: &f64| crate::width::fill(base, *f).1 > 0.0;
            let off = if step.wide {
                crate::defines::Defines::get().frontages().iter().all(over)
            } else {
                crate::defines::Defines::get().frontages().iter().any(over)
            };
            if !step.holds_line && off {
                off_width.push(format!("{} ({})", m.name, clean_num(base)));
            }
            // the division designer's grid, from the defines and the units' groups.
            let d = crate::defines::Defines::get();
            let columns = widths.columns(&m.division.regiments);
            let max_columns = d.num("NMilitary.MAX_DIVISION_BRIGADE_WIDTH");
            if columns > max_columns {
                errors.push(format!(
                    "{who}: {} needs {columns} columns ({}), but a division has {max_columns}: a column holds {} battalions of one group",
                    m.name,
                    widths.by_group(&m.division.regiments),
                    d.num("NMilitary.MAX_DIVISION_BRIGADE_HEIGHT")
                ));
            }
            if i == 0 {
                continue;
            }
            let prev = path[i - 1];
            let c = change(&prev.division, &m.division);
            let xp = c.player_xp * factor;
            total += xp;
            let support = if c.support_changes > 0.0 {
                format!(
                    " + {} support (cost not known)",
                    clean_num(c.support_changes)
                )
            } else {
                String::new()
            };
            lines.push(format!(
                "      from the last step: {} like it, about {} army XP{support}",
                percent(match_score(&prev.division, &m.division)),
                clean_num((xp * 10.0).round() / 10.0)
            ));
            // battalions a step gives up for line battalions are an upgrade, not a loss.
            let line = all_line_units();
            let count = |d: &Division, u: &str| d.regiments.get(u).copied().unwrap_or(0.0);
            let line_added: f64 = line
                .iter()
                .map(|u| (count(&m.division, u) - count(&prev.division, u)).max(0.0))
                .sum();
            let lost: f64 = c
                .removes
                .iter()
                .filter(|(u, _)| !line.contains(*u))
                .map(|(_, n)| n)
                .sum();
            let lost_line = c.removes.keys().any(|u| line.contains(u));
            let replaced = !lost_line && lost <= line_added;
            if !c.removes.is_empty() && !replaced && !chain.steps[m.step].may_revert {
                warnings.push(format!(
                    "{who}: {label} step {} removes {} from step {}",
                    chain.steps[m.step].name,
                    list_units(&c.removes),
                    chain.steps[prev.step].name
                ));
            }
        }
        lines.push(format!(
            "   all steps: about {} army XP, not counting support companies",
            clean_num((total * 10.0).round() / 10.0)
        ));
    }

    let mut dropped: IndexMap<String, usize> = IndexMap::new();
    for m in made {
        for d in &m.dropped {
            *dropped.entry(d.clone()).or_insert(0) += 1;
        }
    }
    if !dropped.is_empty() {
        let list: Vec<String> = dropped
            .iter()
            .map(|(c, n)| format!("{c} from {n}"))
            .collect();
        lines.push(String::new());
        lines.push(format!(
            "Left out to fit {} support companies: {}",
            clean_num(limit_of()),
            list.join(", ")
        ));
    }

    // targets that are never on, or on together.
    let group = &conflicts.groups[gi];
    for t in &group.targets {
        if !conflicts.logic.possible(&[&group.nations, &t.enable]) {
            errors.push(format!("{who}: {} can never be enabled", t.name));
        }
    }
    // the group can hold `keep` templates too, so targets are found by name.
    let at: Vec<Option<usize>> = made
        .iter()
        .map(|m| group.targets.iter().position(|t| t.name == m.name))
        .collect();
    for (i, m) in made.iter().enumerate() {
        for (j, other) in made.iter().enumerate().skip(i + 1) {
            if m.step != other.step {
                continue;
            }
            let (Some(ti), Some(tj)) = (at[i], at[j]) else {
                continue;
            };
            if conflicts.active_together((gi, ti), (gi, tj)) {
                errors.push(format!(
                    "{who}: {} and {} can be on together with the same priority",
                    m.name, other.name
                ));
            }
        }
    }

    // icons, units and support limits.
    let known = known_icons();
    let units = units_in_mod();
    let limit = crate::defines::Defines::get().max_support();
    let mut seen = HashSet::new();
    for m in made {
        if let (Some(icon), Some(known)) = (m.icon, &known) {
            if !known.contains(&icon) && seen.insert(format!("icon {icon}")) {
                errors.push(format!(
                    "{who}: custom_icon {icon} has no sprite (first used by {})",
                    m.name
                ));
            }
        }
        for unit in m.division.units.keys() {
            if !units.contains(unit) && seen.insert(unit.clone()) {
                errors.push(format!("{who}: {unit} is not a unit"));
            }
        }
        let companies: f64 = m.division.support.values().sum();
        if companies > limit {
            errors.push(format!(
                "{who}: {} has {} support companies, but a division can only have {limit}",
                m.name,
                clean_num(companies)
            ));
        }
    }

    // starting divisions that match another unit type better.
    let mut starting = Vec::new();
    for d in conflicts.starting_divisions() {
        let name = d
            .division
            .get("name")
            .unwrap_or("")
            .trim_matches('"')
            .to_string();
        let tag = d.tag.clone().unwrap_or_default();
        starting.push((
            format!("{tag} {name} ({})", d.file),
            d.tag.clone(),
            Division::new(&d.division),
        ));
    }
    let chain_mains: HashSet<String> = made
        .iter()
        .filter_map(|m| main_of(&m.division).map(str::to_string))
        .collect();
    if !off_width.is_empty() {
        off_width.dedup();
        let more = if off_width.len() > 4 {
            format!(" and {} more", off_width.len() - 4)
        } else {
            String::new()
        };
        warnings.push(format!(
            "{who}: {} templates don't fill 80 and 100 wide frontages exactly, so they take an over-width penalty: {}{more}",
            off_width.len(),
            off_width.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        ));
    }

    for warning in odd_matches(conflicts, &starting) {
        if chain_mains
            .iter()
            .any(|main| warning.contains(&format!("is mostly {main} ")))
        {
            warnings.push(format!("{who}: starting template {warning}"));
        }
    }

    if compare {
        if let Some(old) = old {
            lines.push(String::new());
            lines.push(format!(
                "Compared with today's {} ({} targets, this makes {}):",
                old.name,
                old.targets.len(),
                made.len()
            ));
            let shared: HashSet<String> =
                reasons(&conflicts.logic.conditions(&chain.always), flags)
                    .into_iter()
                    .map(|r| r.text)
                    .collect();
            let mut today = Vec::new();
            for t in &old.targets {
                today.extend(
                    reasons(&t.enable, flags)
                        .into_iter()
                        .map(|r| r.text)
                        .filter(|r| !shared.contains(r)),
                );
            }
            today.sort();
            today.dedup();
            if !today.is_empty() {
                lines.push("   today's steps can turn off again through:".to_string());
                for r in &today {
                    lines.push(format!("      {r}"));
                }
            }
            let mut exact = 0;
            let mut differ = Vec::new();
            for t in &old.targets {
                let mut best: Option<(f64, &Made)> = None;
                for m in made {
                    let score = match_score(&t.division, &m.division);
                    if best.map_or(true, |(b, _)| score > b) {
                        best = Some((score, m));
                    }
                }
                match best {
                    Some((score, _)) if score >= 1.0 => exact += 1,
                    Some((score, m)) => differ.push(format!(
                        "      {} ({}) is closest to {} at {}",
                        t.name,
                        list_units(&t.division.regiments),
                        m.name,
                        percent(score)
                    )),
                    None => {}
                }
            }
            lines.push(format!(
                "   {exact} of today's targets have an exact match here; the others:"
            ));
            lines.extend(differ);
        }
    }

    Report {
        lines,
        warnings,
        errors,
    }
}
