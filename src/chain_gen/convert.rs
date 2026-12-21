//! The templates that convert divisions from one chain into another.

use super::*;

/// A converting template: copies one chain division and hands the AI's divisions over to one
/// converted template of an army type.
pub struct Converting {
    /// The first `replace_with` key that sends divisions here, used in its name.
    pub key: String,
    pub replace_with: String,
    /// The chain template whose division it copies.
    pub from: String,
    pub template: Block,
    pub reinforce_prio: String,
    pub icon: Option<u32>,
    /// When a nation is on one of the chain templates it converts from.
    pub enable: Vec<Node>,
    /// The chain templates that hand over here, and how alike each is to the one it copies.
    pub members: Vec<(String, f64)>,
}

/// The `replace_with` key a variant, line and step use: the most specific one written. Variants
/// come first, then lines, then steps, then `default`.
fn handover_key(targets: &Block, variant: &str, line: Option<&str>, step: &str) -> String {
    let mut keys = Vec::new();
    if let Some(l) = line {
        keys.push(format!("{variant}_{l}_{step}"));
        keys.push(format!("{variant}_{l}"));
    }
    keys.push(format!("{variant}_{step}"));
    keys.push(variant.to_string());
    if let Some(l) = line {
        keys.push(format!("{l}_{step}"));
        keys.push(l.to_string());
    }
    keys.push(step.to_string());
    keys.into_iter()
        .find(|k| targets.get(k).is_some())
        .unwrap_or_else(|| "default".to_string())
}

/// True when any branch is: an OR of the branches, or nothing when one of them is always true.
pub(super) fn any_of(branches: Vec<Vec<Node>>) -> Vec<Node> {
    if branches.iter().any(|b| b.is_empty()) {
        return Vec::new();
    }
    if branches.len() == 1 {
        return branches.into_iter().next().unwrap();
    }
    let parts = branches
        .into_iter()
        .map(|b| {
            if b.len() == 1 {
                b.into_iter().next().unwrap()
            } else {
                setting_block("AND", Block::new(b))
            }
        })
        .collect();
    vec![setting_block("OR", Block::new(parts))]
}

/// None of the conditions: nothing when there are none. Variants and lines cover every nation
/// between them, so the ones left out say the same as the ones in, often more shortly.
fn not_any(conditions: Vec<Vec<Node>>) -> Option<Node> {
    let blocks: Vec<Block> = conditions.into_iter().map(Block::new).collect();
    none_of(&blocks.iter().collect::<Vec<_>>())
}

/// The conditions without repeats: a line's `needs` and an `after` gate can both name a tech.
pub(super) fn dedup(nodes: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    for node in nodes {
        let one = [node.clone()];
        if !out
            .iter()
            .any(|n| same_nodes(std::slice::from_ref(n), &one))
        {
            out.push(node);
        }
    }
    out
}

pub(super) fn same_nodes(first: &[Node], second: &[Node]) -> bool {
    same_block(&Block::new(first.to_vec()), &Block::new(second.to_vec()))
}

/// When a nation using one variant and line is on one of `steps`. The AI aims at the latest step
/// that is on, so each run of steps is: its first step on, and the step after it not.
fn steps_cond(
    chain: &Chain,
    line: Option<&Line>,
    has_line: &dyn Fn(usize) -> bool,
    steps: &[usize],
) -> Vec<Node> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &s in steps {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == s => *end = s,
            _ => runs.push((s, s)),
        }
    }
    let needs: Vec<Node> = line.map(|l| l.needs.nodes.clone()).unwrap_or_default();
    let whens = |from: usize, to: usize| -> Vec<Node> {
        chain.steps[from..=to]
            .iter()
            .flat_map(|st| st.when.nodes.iter().cloned())
            .collect()
    };
    let branches = runs
        .iter()
        .map(|&(first, last)| {
            let mut nodes = whens(0, first);
            if has_line(first) {
                nodes.extend(needs.iter().cloned());
            }
            if last + 1 < chain.steps.len() {
                let mut next = whens(first + 1, last + 1);
                if has_line(last + 1) && !has_line(first) {
                    next.extend(needs.iter().cloned());
                }
                if !next.is_empty() {
                    nodes.push(negated(&Block::new(next)));
                }
            }
            nodes
        })
        .collect();
    any_of(branches)
}

/// The converting templates a chain needs for one conversion: one per converted template its
/// divisions hand over to. Each copies its members' `convert_step` (the middle step if not
/// given), or the latest earlier one, else the first: a middle step stays at least 50% like
/// every other step, where the first step doesn't.
pub fn converting(chain: &Chain, made: &[Made], conversion: &Block) -> Vec<Converting> {
    let targets = conversion.get_block("replace_with");
    let main_step = chain
        .convert_step
        .as_ref()
        .and_then(|n| chain.steps.iter().position(|s| &s.name == n))
        .unwrap_or(chain.steps.len() / 2);
    let mut groups: IndexMap<String, (String, Vec<usize>)> = IndexMap::new();
    for (i, m) in made.iter().enumerate() {
        let variant = m.variant.as_deref().unwrap_or("general");
        let key = handover_key(
            &targets,
            variant,
            m.line.as_deref(),
            &chain.steps[m.step].name,
        );
        let target = targets.get(&key).unwrap_or("").to_string();
        groups
            .entry(target)
            .or_insert_with(|| (key, Vec::new()))
            .1
            .push(i);
    }

    let variants: Vec<Option<&Variant>> = std::iter::once(None)
        .chain(chain.variants.iter().map(Some))
        .collect();
    let lines: Vec<Option<&Line>> = if chain.lines.is_empty() {
        vec![None]
    } else {
        chain.lines.iter().map(Some).collect()
    };
    let is = |m: &Made, v: Option<&Variant>, l: Option<&Line>| {
        m.options.is_empty()
            && m.variant.as_deref() == v.map(|x| x.name.as_str())
            && m.line.as_deref() == l.map(|x| x.name.as_str())
    };

    let mut out = Vec::new();
    for (target, (key, members)) in groups {
        let base: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&i| made[i].options.is_empty())
            .collect();
        let Some(&first) = base.first() else { continue };
        let pick = |step: usize| base.iter().copied().find(|&i| made[i].step == step);
        let rep = pick(main_step)
            .or_else(|| (0..main_step).rev().find_map(pick))
            .or_else(|| (main_step..chain.steps.len()).find_map(pick))
            .unwrap_or(first);

        let mut per_variant: Vec<(Option<&Variant>, Vec<Node>)> = Vec::new();
        for &v in &variants {
            let mut per_line: Vec<(Option<&Line>, Vec<Node>)> = Vec::new();
            for &l in &lines {
                let steps: Vec<usize> = base
                    .iter()
                    .filter(|&&i| is(&made[i], v, l))
                    .map(|&i| made[i].step)
                    .collect();
                if steps.is_empty() {
                    continue;
                }
                let has_line = |k: usize| {
                    made.iter()
                        .any(|m| is(m, v, l) && m.step == k && m.has_line)
                };
                per_line.push((l, steps_cond(chain, l, &has_line, &steps)));
            }
            if per_line.is_empty() {
                continue;
            }
            let inner = if per_line.iter().all(|(_, c)| same_nodes(c, &per_line[0].1)) {
                let absent: Vec<Vec<Node>> = lines
                    .iter()
                    .filter(|l| {
                        !per_line
                            .iter()
                            .any(|(p, _)| p.map(|x| &x.name) == l.map(|x| &x.name))
                    })
                    .map(|&l| line_cond(chain, l))
                    .collect();
                if absent.len() < per_line.len() {
                    not_any(absent)
                        .into_iter()
                        .chain(per_line[0].1.clone())
                        .collect()
                } else {
                    any_of(
                        per_line
                            .into_iter()
                            .map(|(l, c)| line_cond(chain, l).into_iter().chain(c).collect())
                            .collect(),
                    )
                }
            } else {
                any_of(
                    per_line
                        .into_iter()
                        .map(|(l, c)| line_cond(chain, l).into_iter().chain(c).collect())
                        .collect(),
                )
            };
            per_variant.push((v, inner));
        }
        let absent: Vec<Vec<Node>> = variants
            .iter()
            .filter(|v| {
                !per_variant
                    .iter()
                    .any(|(p, _)| p.map(|x| &x.name) == v.map(|x| &x.name))
            })
            .map(|&v| variant_cond(chain, v))
            .collect();
        let enable = if per_variant
            .iter()
            .all(|(_, c)| same_nodes(c, &per_variant[0].1))
            && absent.len() < per_variant.len()
        {
            not_any(absent)
                .into_iter()
                .chain(per_variant[0].1.clone())
                .collect()
        } else {
            any_of(
                per_variant
                    .into_iter()
                    .map(|(v, c)| variant_cond(chain, v).into_iter().chain(c).collect())
                    .collect(),
            )
        };

        let copied = &made[rep];
        out.push(Converting {
            key,
            replace_with: target,
            from: copied.name.clone(),
            template: copied
                .node
                .as_block()
                .map(|b| b.get_block("target_template"))
                .unwrap_or_default(),
            reinforce_prio: chain.reinforce_prio.clone(),
            icon: copied.icon,
            enable,
            members: members
                .iter()
                .map(|&i| {
                    (
                        made[i].name.clone(),
                        match_score(&made[i].division, &copied.division),
                    )
                })
                .collect(),
        });
    }
    out
}
