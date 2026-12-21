//! Reading ai_chains.txt: chains, their steps, lines, variants and options, and `like`.

use super::*;

/// Group-level settings copied into the generated group as written.
const GROUP_KEYS: &[&str] = &[
    "upgrade_prio",
    "blocked_for",
    "available_for",
    "front_role_override",
];
/// Conditions that, once true, stay true.
pub(super) const SAFE_KEYS: &[&str] = &["tag", "original_tag", "is_ai", "has_dlc", "always"];

pub fn chains_path() -> PathBuf {
    in_mod(&["templates", "config", "ai_chains.txt"])
}

fn number(block: &Block, key: &str) -> Option<f64> {
    block.get(key).and_then(|s| s.parse::<f64>().ok())
}

pub fn counts(block: &Block) -> IndexMap<String, f64> {
    let mut out = IndexMap::new();
    for node in &block.nodes {
        let n = node
            .as_text()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);
        *out.entry(node.key.clone()).or_insert(0.0) += n;
    }
    out
}

/// `icon = 3`, or `icon = { a = 3 b = 4 }`. The plain one is under "".
pub(super) fn icons(block: &Block) -> IndexMap<String, u32> {
    let mut out = IndexMap::new();
    if let Some(n) = block.get("icon").and_then(|s| s.parse::<u32>().ok()) {
        out.insert(String::new(), n);
    }
    for node in &block.get_block("icon").nodes {
        if let Some(n) = node.as_text().and_then(|s| s.parse::<u32>().ok()) {
            out.insert(node.key.clone(), n);
        }
    }
    out
}

pub(super) fn yes(block: &Block, key: &str) -> bool {
    block.get(key) == Some("yes")
}

#[derive(Clone, Default)]
pub(super) struct Step {
    pub(super) name: String,
    pub(super) main: Option<f64>,
    pub(super) line: Option<f64>,
    pub(super) support: IndexMap<String, f64>,
    pub(super) when: Block,
    pub(super) icon: IndexMap<String, u32>,
    /// Exact line battalions for a line, instead of its ratio.
    pub(super) exact: IndexMap<String, IndexMap<String, f64>>,
    pub(super) may_revert: bool,
    /// Built for numbers to hold the line, so not having to fill frontages exactly.
    pub(super) holds_line: bool,
    /// Wider than 20, such as 40 wide tanks: it only has to fill one frontage exactly.
    pub(super) wide: bool,
    /// Other chains' steps this one waits for, as (chain, step).
    pub(super) after: Vec<(String, String)>,
    /// Other battalions at this step, such as a tank division's motorized infantry.
    pub(super) regiments: IndexMap<String, f64>,
    /// This step's width, instead of the chain's, such as 40 for wide tanks.
    pub(super) width: Option<f64>,
}

impl Step {
    fn read(name: &str, block: &Block, lines: &[Line]) -> Self {
        let mut exact = IndexMap::new();
        for line in lines {
            if let Some(b) = block.get_block_ref(&line.name) {
                exact.insert(line.name.clone(), counts(b));
            }
        }
        Self {
            name: name.to_string(),
            main: number(block, "main"),
            line: number(block, "line"),
            support: counts(&block.get_block("support")),
            when: block.get_block("when"),
            icon: icons(block),
            exact,
            may_revert: yes(block, "may_revert"),
            holds_line: yes(block, "holds_line"),
            wide: yes(block, "wide"),
            after: block
                .get_block("after")
                .nodes
                .iter()
                .filter_map(|n| n.as_text().map(|t| (n.key.clone(), t.to_string())))
                .collect(),
            regiments: counts(&block.get_block("regiments")),
            width: number(block, "width"),
        }
    }
}

#[derive(Clone)]
pub(super) struct Line {
    pub(super) name: String,
    pub(super) ratio: IndexMap<String, f64>,
    pub(super) odd: Option<String>,
    pub(super) support: IndexMap<String, f64>,
    pub(super) when: Block,
    /// Needed once a step has line battalions, such as the tech for them.
    pub(super) needs: Block,
    pub(super) icon: Option<u32>,
    pub(super) may_revert: bool,
}

#[derive(Clone)]
pub(super) struct Variant {
    pub(super) name: String,
    pub(super) when: Block,
    pub(super) main: Option<String>,
    pub(super) swap: IndexMap<String, String>,
    pub(super) support: IndexMap<String, f64>,
    pub(super) icon: IndexMap<String, u32>,
    pub(super) steps: IndexMap<String, Step>,
    pub(super) may_revert: bool,
    /// Battalions added to every step, such as war beasts.
    pub(super) regiments: IndexMap<String, f64>,
    /// Battalion types swapped for others, such as motorized for motorized heavy infantry.
    pub(super) swap_units: IndexMap<String, String>,
}

#[derive(Clone)]
pub(super) struct Extra {
    pub(super) name: String,
    pub(super) support: IndexMap<String, f64>,
    pub(super) when: Block,
    pub(super) may_revert: bool,
    /// The steps it applies to; empty means every step.
    pub(super) steps: Vec<String>,
}

impl Extra {
    /// Whether the option applies to this step at all.
    pub(super) fn applies(&self, step: &str) -> bool {
        self.steps.is_empty() || self.steps.iter().any(|s| s == step)
    }
}

/// One chain as written in the config.
#[derive(Clone)]
pub struct Chain {
    pub name: String,
    pub group: String,
    /// whether `generate` writes it: every chain unless it has `preview_only = yes`
    pub write: bool,
    pub(super) roles: Vec<String>,
    pub(super) copied: Vec<Node>,
    pub(super) main: String,
    pub(super) always: Block,
    pub(super) support: IndexMap<String, f64>,
    pub(super) reinforce_prio: String,
    pub(super) icon: Option<u32>,
    /// Support companies to leave out, in order, when a template has more than fit.
    pub(super) drop_first: Vec<String>,
    pub(super) lines: Vec<Line>,
    pub(super) steps: Vec<Step>,
    pub(super) variants: Vec<Variant>,
    pub(super) options: Vec<Extra>,
    /// Army types this chain's divisions convert into, such as `heavy_infantry`.
    pub converts: Vec<String>,
    /// The step converting templates copy their division from.
    pub(super) convert_step: Option<String>,
    /// How wide each division is: a step that doesn't say `main` gets as many as fit.
    pub(super) width: Option<f64>,
    /// Units in the first step or the last line that need a tech nothing falls back from.
    pub unchecked: Vec<String>,
    /// Holds the rear, like garrisons: front line units shouldn't end up in its templates.
    pub sideline: bool,
    /// The techs the chain's own main battalion needs, for templates whose variant keeps it:
    /// in `always` instead when no variant has a main battalion of its own.
    pub(super) main_needs: Vec<Node>,
}

impl Chain {
    /// The battalion its templates are built around.
    pub fn main_battalion(&self) -> &str {
        &self.main
    }

    /// Every battalion and support company any of its templates can have.
    pub fn units(&self) -> Vec<String> {
        let mut out = vec![self.main.clone()];
        out.extend(self.support.keys().cloned());
        for l in &self.lines {
            out.extend(l.ratio.keys().cloned());
            out.extend(l.support.keys().cloned());
        }
        for s in &self.steps {
            out.extend(s.support.keys().cloned());
            out.extend(s.regiments.keys().cloned());
        }
        for v in &self.variants {
            out.extend(v.main.clone());
            out.extend(v.support.keys().cloned());
            out.extend(v.swap.values().cloned());
            out.extend(v.swap_units.values().cloned());
            out.extend(v.regiments.keys().cloned());
        }
        for o in &self.options {
            out.extend(o.support.keys().cloned());
        }
        let mut seen = HashSet::new();
        out.retain(|u| seen.insert(u.clone()));
        out
    }

    /// Its roles.
    pub fn role_names(&self) -> &[String] {
        &self.roles
    }

    /// Its main battalion, and each variant's.
    /// The battalions its lines add: the stronger infantry next to the main battalions.
    pub fn line_units(&self) -> Vec<String> {
        self.lines
            .iter()
            .flat_map(|l| l.ratio.keys().cloned())
            .collect()
    }

    pub fn mains(&self) -> Vec<String> {
        let mut out = vec![self.main.clone()];
        out.extend(self.variants.iter().filter_map(|v| v.main.clone()));
        out
    }

    /// Its step names, in order.
    pub fn step_names(&self) -> Vec<&str> {
        self.steps.iter().map(|s| s.name.as_str()).collect()
    }

    /// The other chains' steps a step waits for, as (chain, step).
    pub fn waits_for(&self, step: usize) -> &[(String, String)] {
        &self.steps[step].after
    }

    fn read(node: &Node) -> Result<Self> {
        let block = node.as_block().cloned().unwrap_or_default();
        let name = node.key.clone();
        let group = block
            .get("group")
            .map(str::to_string)
            .unwrap_or_else(|| format!("{name}_templates"));
        let Some(main) = block.get("main").map(str::to_string) else {
            return Err(Failure(format!("{name}: needs main, its main battalion")));
        };
        let lines: Vec<Line> = block
            .get_block("lines")
            .nodes
            .iter()
            .filter_map(|n| n.as_block().map(|b| (n.key.clone(), b.clone())))
            .map(|(key, b)| {
                let ratio = match b.get("unit") {
                    Some(unit) => IndexMap::from([(unit.to_string(), 1.0)]),
                    None => counts(&b.get_block("unit")),
                };
                Line {
                    name: key,
                    ratio,
                    odd: b.get("odd").map(str::to_string),
                    support: counts(&b.get_block("support")),
                    when: b.get_block("when"),
                    needs: b.get_block("needs"),
                    icon: b.get("icon").and_then(|s| s.parse().ok()),
                    may_revert: yes(&b, "may_revert"),
                }
            })
            .collect();
        let steps: Vec<Step> = block
            .get_block("steps")
            .nodes
            .iter()
            .filter_map(|n| n.as_block().map(|b| Step::read(&n.key, b, &lines)))
            .collect();
        if steps.is_empty() {
            return Err(Failure(format!("{name}: needs at least one step")));
        }
        let width = number(&block, "width");
        for step in &steps {
            if step.main.is_none() && width.is_none() {
                return Err(Failure(format!(
                    "{name}: step {} needs main, how many {main} it has, or the chain needs width",
                    step.name
                )));
            }
        }
        let variants = block
            .get_block("variants")
            .nodes
            .iter()
            .filter_map(|n| n.as_block().map(|b| (n.key.clone(), b.clone())))
            .map(|(key, b)| Variant {
                name: key,
                when: b.get_block("when"),
                main: b.get("main").map(str::to_string),
                swap: b
                    .get_block("swap_support")
                    .nodes
                    .iter()
                    .filter_map(|n| n.as_text().map(|t| (n.key.clone(), t.to_string())))
                    .collect(),
                swap_units: b
                    .get_block("swap_units")
                    .nodes
                    .iter()
                    .filter_map(|n| n.as_text().map(|t| (n.key.clone(), t.to_string())))
                    .collect(),
                support: counts(&b.get_block("support")),
                icon: icons(&b),
                steps: b
                    .get_block("steps")
                    .nodes
                    .iter()
                    .filter_map(|n| {
                        n.as_block()
                            .map(|s| (n.key.clone(), Step::read(&n.key, s, &lines)))
                    })
                    .collect(),
                may_revert: yes(&b, "may_revert"),
                regiments: counts(&b.get_block("regiments")),
            })
            .collect();
        let options = block
            .get_block("options")
            .nodes
            .iter()
            .filter_map(|n| n.as_block().map(|b| (n.key.clone(), b.clone())))
            .map(|(key, b)| Extra {
                name: key,
                support: counts(&b.get_block("support")),
                when: b.get_block("when"),
                may_revert: yes(&b, "may_revert"),
                steps: b
                    .get_block("steps")
                    .nodes
                    .iter()
                    .map(|n| n.key.clone())
                    .collect(),
            })
            .collect();
        // `keep` holds hand-written templates that stay in the group as written.
        let copied = block
            .nodes
            .iter()
            .filter(|n| GROUP_KEYS.contains(&n.key.as_str()))
            .cloned()
            .chain(block.get_block("keep").nodes)
            .collect();
        Ok(Self {
            name,
            group,
            write: !yes(&block, "preview_only"),
            roles: block
                .all("role")
                .filter_map(|n| n.as_text().map(str::to_string))
                .collect(),
            copied,
            main,
            always: block.get_block("always"),
            support: counts(&block.get_block("support")),
            reinforce_prio: block.get("reinforce_prio").unwrap_or("1").to_string(),
            icon: block.get("icon").and_then(|s| s.parse().ok()),
            drop_first: block
                .get_block("drop_first")
                .nodes
                .iter()
                .map(|n| n.key.clone())
                .collect(),
            lines,
            steps,
            variants,
            options,
            converts: block
                .get_block("converts")
                .nodes
                .iter()
                .map(|n| n.key.clone())
                .collect(),
            convert_step: block.get("convert_step").map(str::to_string),
            width,
            unchecked: Vec::new(),
            sideline: yes(&block, "sideline"),
            main_needs: Vec::new(),
        }
        .with_unlocks())
    }

    /// Adds the techs its units need where a missing tech makes the AI fall back, never inside
    /// a single template, which could leave a nation with none: the main battalion's to
    /// `always`; a later step's new units to that step; a variant's or option's to its own
    /// condition, so the plain version still covers nations without it; a line's support to
    /// its condition (but the last line, the fallback) and its battalions to its `needs`.
    /// What's in the first step or the last line can't fall back, so it's listed in `unchecked`.
    fn with_unlocks(mut self) -> Self {
        let u = crate::unlocks::Unlocks::get();
        // only what the techs a template already checks don't cover.
        let conds = |units: Vec<String>, known: Vec<String>| -> Vec<Node> {
            units
                .iter()
                .filter(|x| !u.covered(x, &known))
                .filter_map(|x| u.condition(x))
                .collect()
        };
        let main = conds(vec![self.main.clone()], techs_in(&[&self.always]));
        // a variant with its own main battalion mustn't need the chain's.
        if self.variants.iter().any(|v| v.main.is_some()) {
            self.main_needs = main;
        } else {
            add_all(&mut self.always, main);
        }
        let always = self.always.clone();
        for s in self.steps.iter_mut().skip(1) {
            let units = s
                .support
                .keys()
                .chain(s.regiments.keys())
                .cloned()
                .collect();
            let n = conds(units, techs_in(&[&always, &s.when]));
            add_all(&mut s.when, n);
        }
        let last = self.lines.len().saturating_sub(1);
        for (i, l) in self.lines.iter_mut().enumerate() {
            let n = conds(
                l.ratio.keys().cloned().collect(),
                techs_in(&[&always, &l.when, &l.needs]),
            );
            add_all(&mut l.needs, n);
            if i < last {
                let n = conds(
                    l.support.keys().cloned().collect(),
                    techs_in(&[&always, &l.when]),
                );
                add_all(&mut l.when, n);
            }
        }
        for v in self.variants.iter_mut() {
            let mut units: Vec<String> = v
                .support
                .keys()
                .chain(v.swap.values())
                .chain(v.swap_units.values())
                .chain(v.regiments.keys())
                .cloned()
                .collect();
            units.extend(v.main.clone());
            let n = conds(units, techs_in(&[&always, &v.when]));
            add_all(&mut v.when, n);
        }
        for o in self.options.iter_mut() {
            let n = conds(
                o.support.keys().cloned().collect(),
                techs_in(&[&always, &o.when]),
            );
            add_all(&mut o.when, n);
        }
        // the baseline: nothing to fall back to, so a warning instead of a hidden template.
        let mut base: Vec<String> = self.support.keys().cloned().collect();
        if let Some(first) = self.steps.first() {
            base.extend(first.support.keys().cloned());
            base.extend(first.regiments.keys().cloned());
        }
        if let Some(l) = self.lines.last() {
            base.extend(l.support.keys().cloned());
        }
        base.sort();
        base.dedup();
        let known = techs_in(&[&always]);
        for unit in base {
            let techs = u.techs_of(&unit);
            if !u.covered(&unit, &known) {
                self.unchecked
                    .push(format!("{unit} ({})", techs.join(" or ")));
            }
        }
        self
    }
}

/// The techs these conditions require outright: `has_tech` at the top, not inside OR or NOT.
fn techs_in(blocks: &[&Block]) -> Vec<String> {
    blocks
        .iter()
        .flat_map(|b| b.all("has_tech"))
        .filter_map(|n| n.as_text().map(str::to_string))
        .collect()
}

/// Adds each condition the block doesn't have yet.
fn add_all(block: &mut Block, nodes: Vec<Node>) {
    for n in nodes {
        let one = [n.clone()];
        if !block
            .nodes
            .iter()
            .any(|m| same_nodes(std::slice::from_ref(m), &one))
        {
            block.nodes.push(n);
        }
    }
}

/// The chains in ai_chains.txt. Read once per run: nothing the tool does changes the file.
pub fn load() -> Result<Vec<Chain>> {
    static ONE: OnceLock<Result<Vec<Chain>>> = OnceLock::new();
    ONE.get_or_init(|| {
        let path = chains_path();
        if !exists(&path) {
            return Ok(Vec::new());
        }
        let nodes: Vec<Node> = parse(&path, None)?
            .nodes
            .into_iter()
            .filter(|n| n.is_block())
            .collect();
        nodes
            .iter()
            .map(|n| inherit(n, &nodes, 0).and_then(|n| Chain::read(&n)))
            .collect()
    })
    .clone()
}

/// Every battalion any chain uses as a line battalion, such as fireteams and demolition teams.
pub fn all_line_units() -> &'static HashSet<String> {
    static ONE: OnceLock<HashSet<String>> = OnceLock::new();
    ONE.get_or_init(|| {
        load()
            .unwrap_or_default()
            .iter()
            .flat_map(Chain::line_units)
            .collect()
    })
}

/// Settings a chain never takes from the chain it is `like`: they belong to its own group.
const NOT_INHERITED: &[&str] = &[
    "group",
    "preview_only",
    "converts",
    "convert_step",
    "keep",
    "sideline",
    "role",
    "roles",
];

/// A chain with `like = other` starts from the other chain's settings, and each setting it
/// writes itself replaces the other's whole, except `steps`: there each step's settings replace
/// only the same settings of the other's step. Group settings (GROUP_KEYS) are not taken over.
fn inherit(node: &Node, all: &[Node], depth: usize) -> Result<Node> {
    let block = node.as_block().cloned().unwrap_or_default();
    let Some(like) = block.get("like").map(str::to_string) else {
        return Ok(node.clone());
    };
    let Some(parent) = all.iter().find(|n| n.key == like) else {
        return Err(Failure(format!(
            "{}: like = {like}, but there's no chain {like}",
            node.key
        )));
    };
    if depth > 8 {
        return Err(Failure(format!(
            "{}: like goes round in a circle",
            node.key
        )));
    }
    let parent = inherit(parent, all, depth + 1)?;
    let mut nodes: Vec<Node> = parent
        .as_block()
        .cloned()
        .unwrap_or_default()
        .nodes
        .into_iter()
        .filter(|n| {
            !NOT_INHERITED.contains(&n.key.as_str()) && !GROUP_KEYS.contains(&n.key.as_str())
        })
        .collect();
    for n in block.nodes.into_iter().filter(|n| n.key != "like") {
        match nodes.iter_mut().find(|m| m.key == n.key) {
            Some(m) if n.key == "steps" => *m = merge(m, &n, 2),
            Some(m) => *m = n,
            None => nodes.push(n),
        }
    }
    Ok(setting_block(node.key.clone(), Block::new(nodes)))
}

/// `over` laid on `base`, `depth` levels deep: below that, a setting replaces the other whole.
fn merge(base: &Node, over: &Node, depth: usize) -> Node {
    let (Some(b), Some(o)) = (base.as_block(), over.as_block()) else {
        return over.clone();
    };
    if depth == 0 {
        return over.clone();
    }
    let mut nodes = b.nodes.clone();
    for n in &o.nodes {
        match nodes.iter_mut().find(|m| m.key == n.key) {
            Some(m) => *m = merge(m, n, depth - 1),
            None => nodes.push(n.clone()),
        }
    }
    setting_block(base.key.clone(), Block::new(nodes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdx::parse_text;

    /// What a chain generates, from its text.
    fn generated_from(text: &str) -> String {
        let node = parse_text(text, "test", None).unwrap().nodes.remove(0);
        let chain = Chain::read(&node).unwrap();
        render_group(&chain, &expand(&chain))
    }

    #[test]
    fn comments_anywhere_in_a_chain_change_nothing() {
        let plain = "test = {
	group = test_templates
	role = infantry
	main = infantry
	support = { anti_tank_company = 1 }
	steps = {
		start = { main = 9 holds_line = yes }
		upgrade = {
			main = 10
			support = { logistics_company = 1 }
			when = { has_tech = infantry_weapons1 }
		}
	}
}
";
        let commented = "# a chain for the test
test = { # opens the chain
	group = test_templates # the file
	role = infantry
	main = infantry#no space
	support = { anti_tank_company = 1 } # } a brace in a comment
	# main = militia
	steps = {
		start = { main = 9 holds_line = yes } # the first step
		upgrade = {
			main = 10 # one more
			support = { # added to the step before's
				logistics_company = 1
			}
			when = {
				has_tech = infantry_weapons1 # the tech
				# has_tech = infantry_weapons2
			}
		}
	}
} # end
";
        assert_eq!(generated_from(plain), generated_from(commented));
    }

    #[test]
    fn the_readme_example_is_a_real_chain() {
        // git can check it out with either line ending
        let readme = include_str!("../../README.md").replace("\r\n", "\n");
        let marker = readme
            .find("the_readme_example_is_a_real_chain")
            .expect("the README has lost its example marker");
        let rest = &readme[marker..];
        let start = rest.find("```\n").unwrap() + 4;
        let end = start + rest[start..].find("\n```").unwrap();
        let node = parse_text(&rest[start..end], "README.md", None)
            .unwrap()
            .nodes
            .remove(0);
        let chain = Chain::read(&node).unwrap();
        assert!(!expand(&chain).is_empty());

        let config = crate::config::Config::load().unwrap();
        let mut conflicts = Conflicts::load(&config.focuses()).unwrap();
        let report = check_chain(&mut conflicts, &chain, false, &FlagUse::scan());
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        for w in &report.warnings {
            eprintln!("README example: {w}");
        }
    }
}
