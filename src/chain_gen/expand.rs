//! Turning a chain into templates: every step crossed with its lines, variants and options.

use super::*;

/// Splits `n` line battalions by a ratio. The `odd` unit gets leftovers first.
fn split(ratio: &IndexMap<String, f64>, odd: Option<&str>, n: f64) -> IndexMap<String, f64> {
    let total: f64 = ratio.values().sum();
    let mut out: IndexMap<String, f64> = IndexMap::new();
    if n <= 0.0 || total <= 0.0 {
        return out;
    }
    let mut fractions = Vec::new();
    for (unit, w) in ratio {
        let exact = n * w / total;
        out.insert(unit.clone(), exact.floor());
        fractions.push((unit.clone(), exact - exact.floor()));
    }
    fractions.sort_by(|a, b| {
        let a_odd = Some(a.0.as_str()) == odd;
        let b_odd = Some(b.0.as_str()) == odd;
        b_odd.cmp(&a_odd).then(b.1.total_cmp(&a.1))
    });
    let mut left = n - out.values().sum::<f64>();
    let mut i = 0;
    while left > 0.0 && !fractions.is_empty() {
        *out.get_mut(&fractions[i % fractions.len()].0).unwrap() += 1.0;
        left -= 1.0;
        i += 1;
    }
    out.retain(|_, v| *v > 0.0);
    out
}

pub(super) fn add(into: &mut IndexMap<String, f64>, from: &IndexMap<String, f64>) {
    for (k, v) in from {
        *into.entry(k.clone()).or_insert(0.0) += v;
    }
}

/// `NOT = { a }`, or `NOT = { AND = { a b } }` for more than one.
pub(super) fn negated(block: &Block) -> Node {
    let inner = if block.nodes.len() == 1 {
        block.clone()
    } else {
        Block::new(vec![setting_block("AND", block.clone())])
    };
    setting_block("NOT", inner)
}

/// `NOT = { AND = {a} AND = {b} }`: none of them.
pub(super) fn none_of(blocks: &[&Block]) -> Option<Node> {
    let parts: Vec<Node> = blocks
        .iter()
        .filter(|b| !b.is_empty())
        .map(|b| {
            if b.nodes.len() == 1 {
                b.nodes[0].clone()
            } else {
                setting_block("AND", (*b).clone())
            }
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(setting_block("NOT", Block::new(parts)))
    }
}

/// What makes a nation use a variant: its own `when`, and none of the earlier ones.
pub(super) fn variant_cond(chain: &Chain, variant: Option<&Variant>) -> Vec<Node> {
    match variant {
        None => none_of(&chain.variants.iter().map(|v| &v.when).collect::<Vec<_>>())
            .into_iter()
            .collect(),
        Some(v) => {
            let at = chain
                .variants
                .iter()
                .position(|x| x.name == v.name)
                .unwrap();
            let earlier: Vec<&Block> = chain.variants[..at].iter().map(|x| &x.when).collect();
            v.when
                .nodes
                .iter()
                .cloned()
                .chain(none_of(&earlier))
                .collect()
        }
    }
}

/// What makes a nation use a line: its own `when`, and none of the earlier ones.
pub(super) fn line_cond(chain: &Chain, line: Option<&Line>) -> Vec<Node> {
    match line {
        None => Vec::new(),
        Some(l) => {
            let at = chain.lines.iter().position(|x| x.name == l.name).unwrap();
            let earlier: Vec<&Block> = chain.lines[..at].iter().map(|x| &x.when).collect();
            l.when
                .nodes
                .iter()
                .cloned()
                .chain(none_of(&earlier))
                .collect()
        }
    }
}

fn units_block(units: &IndexMap<String, f64>) -> Block {
    Block::new(
        units
            .iter()
            .map(|(k, v)| setting(k.clone(), clean_num(*v).to_string()))
            .collect(),
    )
}

/// One generated AI template.
pub struct Made {
    pub name: String,
    pub variant: Option<String>,
    pub line: Option<String>,
    pub step: usize,
    pub options: Vec<String>,
    pub division: Division,
    /// Whether it has line battalions.
    pub has_line: bool,
    pub icon: Option<u32>,
    /// Support companies left out to fit the limit.
    pub dropped: Vec<String>,
    pub node: Node,
}

/// When another chain's conditions allow one of its steps: the `when`s of its steps up to there,
/// and, once that step has line battalions, its line's `needs`. That's "infantry may upgrade
/// now", not "infantry has upgraded". With `line`, a chain that has a line of the same name uses
/// only that line's `needs`, since both chains are on the same line. `None` when the chain or step
/// doesn't exist.
pub fn gate(chains: &[Chain], chain: &str, step: &str, line: Option<&str>) -> Option<Vec<Node>> {
    let other = chains.iter().find(|c| c.name == chain)?;
    let at = other.steps.iter().position(|s| s.name == step)?;
    let mut nodes: Vec<Node> = other.steps[..=at]
        .iter()
        .flat_map(|s| s.when.nodes.iter().cloned())
        .collect();
    let has_line = other.steps[at].line.unwrap_or(0.0) > 0.0 || !other.steps[at].exact.is_empty();
    if has_line && !other.lines.is_empty() {
        let first = &other.lines[0].needs.nodes;
        if let Some(same) = line.and_then(|n| other.lines.iter().find(|l| l.name == n)) {
            nodes.extend(same.needs.nodes.iter().cloned());
        } else if other
            .lines
            .iter()
            .all(|l| same_nodes(&l.needs.nodes, first))
        {
            nodes.extend(first.iter().cloned());
        } else {
            nodes.extend(any_of(
                other
                    .lines
                    .iter()
                    .map(|l| {
                        line_cond(other, Some(l))
                            .into_iter()
                            .chain(l.needs.nodes.iter().cloned())
                            .collect()
                    })
                    .collect(),
            ));
        }
    }
    Some(nodes)
}

/// A step's own `after` gates on one line, as conditions. A gate that names nothing is
/// `always = no`; `check_chain` reports it.
fn step_gates(chains: &[Chain], step: &Step, line: Option<&str>) -> Vec<Node> {
    step.after
        .iter()
        .flat_map(|(c, st)| {
            gate(chains, c, st, line).unwrap_or_else(|| vec![setting("always", "no")])
        })
        .collect()
}

pub fn expand(chain: &Chain) -> Vec<Made> {
    let limit = crate::defines::Defines::get().max_support();
    let chains = if chain.steps.iter().any(|s| !s.after.is_empty()) {
        load().unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut made = Vec::new();
    let variants: Vec<Option<&Variant>> = std::iter::once(None)
        .chain(chain.variants.iter().map(Some))
        .collect();
    let lines: Vec<Option<&Line>> = if chain.lines.is_empty() {
        vec![None]
    } else {
        chain.lines.iter().map(Some).collect()
    };

    for variant in &variants {
        let variant_cond = variant_cond(chain, *variant);
        for line in &lines {
            let line_cond = line_cond(chain, *line);
            for bits in 0..(1usize << chain.options.len()) {
                let on: Vec<&Extra> = chain
                    .options
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| bits & (1 << i) != 0)
                    .map(|(_, o)| o)
                    .collect();
                let mut previous_icon: Option<u32> = None;
                for (si, step) in chain.steps.iter().enumerate() {
                    let over = variant.and_then(|v| v.steps.get(&step.name));
                    let written = over.and_then(|o| o.main).or(step.main);
                    let main_count = written.unwrap_or(0.0);
                    let line_count = over.and_then(|o| o.line).or(step.line).unwrap_or(0.0);
                    let main_unit = variant
                        .and_then(|v| v.main.clone())
                        .unwrap_or(chain.main.clone());

                    let mut regiments = IndexMap::from([(main_unit.clone(), main_count)]);
                    let mut has_line = false;
                    if let Some(l) = line {
                        let exact = over
                            .and_then(|o| o.exact.get(&l.name))
                            .or_else(|| step.exact.get(&l.name));
                        let split_units = match exact {
                            Some(e) => e.clone(),
                            None => split(&l.ratio, l.odd.as_deref(), line_count),
                        };
                        has_line = split_units.values().any(|n| *n > 0.0);
                        add(&mut regiments, &split_units);
                    }
                    match over.filter(|o| !o.regiments.is_empty()) {
                        Some(o) => add(&mut regiments, &o.regiments),
                        None => add(&mut regiments, &step.regiments),
                    }
                    if let Some(v) = variant {
                        add(&mut regiments, &v.regiments);
                        for (from, to) in &v.swap_units {
                            if let Some(n) = regiments.shift_remove(from) {
                                *regiments.entry(to.clone()).or_insert(0.0) += n;
                            }
                        }
                    }
                    // no main count written: as many as fill the width, after the other battalions.
                    if written.is_none() {
                        let width = step
                            .width
                            .or(chain.width)
                            .unwrap_or(crate::defines::Defines::get().even_width());
                        let key = variant
                            .and_then(|v| v.swap_units.get(&main_unit))
                            .cloned()
                            .unwrap_or(main_unit.clone());
                        let w = crate::width::Widths::get();
                        let rest: f64 = regiments
                            .iter()
                            .filter(|(k, _)| **k != key)
                            .map(|(k, n)| n * w.unit(k))
                            .sum();
                        let mut count = ((width - rest) / w.unit(&key) + 1e-9).floor().max(0.0);
                        // no more than fit the designer's columns.
                        let max_columns = crate::defines::Defines::get()
                            .num("NMilitary.MAX_DIVISION_BRIGADE_WIDTH");
                        while count > 0.0 {
                            regiments.insert(key.clone(), count);
                            if w.columns(&regiments) <= max_columns {
                                break;
                            }
                            count -= 1.0;
                        }
                        regiments.insert(key, count);
                    }
                    regiments.retain(|_, v| *v > 0.0);

                    let mut support = chain.support.clone();
                    for earlier in &chain.steps[..=si] {
                        add(&mut support, &earlier.support);
                        if let Some(o) = variant.and_then(|v| v.steps.get(&earlier.name)) {
                            add(&mut support, &o.support);
                        }
                    }
                    if let Some(l) = line {
                        add(&mut support, &l.support);
                    }
                    if let Some(v) = variant {
                        add(&mut support, &v.support);
                        for (from, to) in &v.swap {
                            if let Some(n) = support.shift_remove(from) {
                                *support.entry(to.clone()).or_insert(0.0) += n;
                            }
                        }
                    }
                    for o in &on {
                        add(&mut support, &o.support);
                    }
                    let mut dropped = Vec::new();
                    for company in &chain.drop_first {
                        if support.values().sum::<f64>() <= limit {
                            break;
                        }
                        if let Some(n) = support.get_mut(company) {
                            *n -= 1.0;
                            dropped.push(company.clone());
                        }
                    }
                    support.retain(|_, n| *n > 0.0);

                    let mut enable: Vec<Node> = chain.always.nodes.clone();
                    if variant.is_none_or(|v| v.main.is_none()) {
                        enable.extend(chain.main_needs.iter().cloned());
                    }
                    enable.extend(variant_cond.iter().cloned());
                    enable.extend(line_cond.iter().cloned());
                    for earlier in &chain.steps[..=si] {
                        enable.extend(earlier.when.nodes.iter().cloned());
                        enable.extend(step_gates(&chains, earlier, line.map(|l| l.name.as_str())));
                    }
                    if let Some(l) = line {
                        if has_line {
                            enable.extend(l.needs.nodes.iter().cloned());
                        }
                    }
                    for o in &chain.options {
                        if o.when.is_empty() || !o.applies(&step.name) {
                            continue;
                        }
                        if on.iter().any(|x| x.name == o.name) {
                            enable.extend(o.when.nodes.iter().cloned());
                        } else {
                            enable.push(negated(&o.when));
                        }
                    }

                    let line_name = line.map(|l| l.name.as_str()).unwrap_or("");
                    let icon = variant
                        .and_then(|v| v.icon.get(&step.name).or_else(|| v.icon.get("")))
                        .copied()
                        .or_else(|| {
                            step.icon
                                .get(line_name)
                                .or_else(|| step.icon.get(""))
                                .copied()
                        })
                        .or_else(|| line.and_then(|l| l.icon))
                        .or(previous_icon)
                        .or(chain.icon);
                    previous_icon = icon;
                    // an option limited to other steps makes no template of its own here.
                    if on.iter().any(|o| !o.applies(&step.name)) {
                        continue;
                    }

                    let mut name = chain.name.clone();
                    if let Some(v) = variant {
                        name.push_str(&format!("_{}", v.name));
                    }
                    if let Some(l) = line {
                        name.push_str(&format!("_{}", l.name));
                    }
                    name.push_str(&format!("_{}", step.name));
                    for o in &on {
                        name.push_str(&format!("_{}", o.name));
                    }

                    // the game rejects an empty support block, so it's left out.
                    let mut parts = Vec::new();
                    if !support.is_empty() {
                        parts.push(setting_block("support", units_block(&support)));
                    }
                    parts.push(setting_block("regiments", units_block(&regiments)));
                    let template = Block::new(parts);
                    let division = Division::new(&template);
                    let mut body = vec![setting("reinforce_prio", chain.reinforce_prio.clone())];
                    if let Some(i) = icon {
                        body.push(setting("custom_icon", i.to_string()));
                    }
                    body.push(setting_block("enable", Block::new(dedup(enable))));
                    body.push(setting_block(
                        "upgrade_prio",
                        Block::new(vec![setting("factor", (si + 1).to_string())]),
                    ));
                    body.push(setting_block(
                        "can_upgrade_in_field",
                        Block::new(vec![setting("always", "yes")]),
                    ));
                    body.push(setting_block("target_template", template));

                    made.push(Made {
                        name: name.clone(),
                        variant: variant.map(|v| v.name.clone()),
                        line: line.map(|l| l.name.clone()),
                        step: si,
                        options: on.iter().map(|o| o.name.clone()).collect(),
                        division,
                        has_line,
                        icon,
                        dropped,
                        node: setting_block(name, Block::new(body)),
                    });
                }
            }
        }
    }
    link_steps(&mut made);
    made
}

/// How alike a template must be before the AI moves a step on by match. Above 1 no template can
/// get there, so a step only moves on when the next one wins on upgrade_prio, as the game's own
/// documentation does for its tank chains.
const NEVER_BY_MATCH: &str = "1.5";

/// Points every step at the next one of the same variant, line and options. The game upgrades
/// divisions in the field to a target's `replace_with`, so without it they stay on the old
/// template when the AI moves to the next step.
fn link_steps(made: &mut [Made]) {
    let next: Vec<Option<String>> = made
        .iter()
        .map(|m| {
            made.iter()
                .filter(|n| {
                    n.step > m.step
                        && n.variant == m.variant
                        && n.line == m.line
                        && n.options == m.options
                })
                .min_by_key(|n| n.step)
                .map(|n| n.name.clone())
        })
        .collect();
    for (m, next) in made.iter_mut().zip(next) {
        let Some(next) = next else {
            continue;
        };
        let mut body = m.node.as_block().cloned().unwrap_or_default();
        if body.keys().contains(&"replace_with") {
            continue;
        }
        body.nodes.push(setting("replace_at_match", NEVER_BY_MATCH));
        body.nodes.push(setting("replace_with", next));
        m.node = setting_block(m.name.clone(), body);
    }
}
