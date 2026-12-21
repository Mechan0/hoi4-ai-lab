//! Writing a chain's generated template group.

use super::*;

/// The AI template group, as a node.
pub fn group_node(chain: &Chain, made: &[Made]) -> Node {
    let mut nodes: Vec<Node> = chain
        .roles
        .iter()
        .map(|r| setting("role", r.clone()))
        .collect();
    nodes.extend(chain.copied.iter().cloned());
    nodes.extend(made.iter().map(|m| m.node.clone()));
    setting_block(chain.group.clone(), Block::new(nodes))
}

pub fn render_group(chain: &Chain, made: &[Made]) -> String {
    let group = group_node(chain, made);
    let inner = group.as_block().cloned().unwrap_or_default();
    let mut lines = vec![format!("{} = {{", chain.group)];
    for (i, node) in inner.nodes.iter().enumerate() {
        if i > 0 && (node.is_block() || inner.nodes[i - 1].is_block()) {
            lines.push(String::new());
        }
        lines.extend(render(&Block::new(vec![node.clone()]), 1, true));
    }
    lines.push("}".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// The generated files, for every chain without `preview_only = yes`.
pub fn generated(header: &str) -> Result<IndexMap<PathBuf, String>> {
    let mut files = IndexMap::new();
    for chain in load()? {
        if !chain.write {
            continue;
        }
        let made = expand(&chain);
        let path = in_mod(&["common", "ai_templates", &format!("{}.txt", chain.group)]);
        files.insert(path, format!("{header}\n{}", render_group(&chain, &made)));
    }
    Ok(files)
}

// ---- checks ----
