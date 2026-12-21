//! Reads and writes Paradox script, the `key = { ... }` format.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;
use regex::Regex;

use crate::files::{base_name, in_mod, list_all_files, read};

const SPACED_BLOCKS: &[&str] = &["upgrade_prio", "target_template"];

/// A mistake the user can fix. It is shown as a message, not a crash.
#[derive(Debug, Clone)]
pub struct Failure(pub String);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

impl From<std::io::Error> for Failure {
    fn from(err: std::io::Error) -> Self {
        Failure(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

#[derive(Debug, Clone)]
pub enum Value {
    Text(String),
    Block(Block),
}

/// One entry, such as `factor = 2`. Its value is text or another Block.
#[derive(Debug, Clone)]
pub struct Node {
    pub key: String,
    pub op: Option<String>,
    pub value: Option<Value>,
    pub inline: bool,
}

impl Node {
    pub fn bare(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            op: None,
            value: None,
            inline: false,
        }
    }

    pub fn new(key: impl Into<String>, op: impl Into<String>, value: Value, inline: bool) -> Self {
        Self {
            key: key.into(),
            op: Some(op.into()),
            value: Some(value),
            inline,
        }
    }

    pub fn is_block(&self) -> bool {
        matches!(self.value, Some(Value::Block(_)))
    }

    pub fn as_text(&self) -> Option<&str> {
        match &self.value {
            Some(Value::Text(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_block(&self) -> Option<&Block> {
        match &self.value {
            Some(Value::Block(b)) => Some(b),
            _ => None,
        }
    }
}

/// Everything between `{` and `}`. The same key can appear more than once.
#[derive(Debug, Clone, Default)]
pub struct Block {
    pub nodes: Vec<Node>,
}

impl Block {
    pub fn new(nodes: Vec<Node>) -> Self {
        Self { nodes }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn add(&mut self, node: Node) {
        self.nodes.push(node);
    }

    pub fn keys(&self) -> Vec<&str> {
        self.nodes.iter().map(|n| n.key.as_str()).collect()
    }

    /// Every entry with this key.
    pub fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Node> {
        self.nodes.iter().filter(move |n| n.key == key)
    }

    /// The text value of the first entry with this key, or None.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.nodes
            .iter()
            .find(|n| n.key == key)
            .and_then(|n| n.as_text())
    }

    /// The raw Value of the first entry with this key, or None.
    pub fn get_value(&self, key: &str) -> Option<&Value> {
        self.nodes
            .iter()
            .find(|n| n.key == key)
            .and_then(|n| n.value.as_ref())
    }

    /// Like get, but always returns a Block, empty if there is none.
    pub fn get_block(&self, key: &str) -> Block {
        self.nodes
            .iter()
            .find(|n| n.key == key)
            .and_then(|n| n.as_block())
            .cloned()
            .unwrap_or_default()
    }

    /// Borrows the Block if present.
    pub fn get_block_ref(&self, key: &str) -> Option<&Block> {
        self.nodes
            .iter()
            .find(|n| n.key == key)
            .and_then(|n| n.as_block())
    }

    /// Every entry at every depth (pre-order).
    pub fn walk(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        self.walk_into(&mut out);
        out
    }

    fn walk_into<'a>(&'a self, out: &mut Vec<&'a Node>) {
        for node in &self.nodes {
            out.push(node);
            if let Some(block) = node.as_block() {
                block.walk_into(out);
            }
        }
    }
}

pub fn setting(key: impl Into<String>, value: impl Into<String>) -> Node {
    Node::new(key, "=", Value::Text(value.into()), false)
}

pub fn setting_block(key: impl Into<String>, block: Block) -> Node {
    Node::new(key, "=", Value::Block(block), false)
}

pub fn is_template(node: &Node) -> bool {
    node.as_block()
        .map(|b| b.get_value("target_template").is_some())
        .unwrap_or(false)
}

fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r##"#[^\n]*|\n|"[^"\n]*"|[{}]|[<>=!]+|[^\s{}<>=!"#]+"##).unwrap())
}

/// The text with its `#` comments taken out, for scans that search the text itself. A `#` in
/// quotes is text, as the parser reads it; lines stay where they were.
pub fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    let mut comment = false;
    for c in text.chars() {
        match c {
            '\n' => {
                quoted = false;
                comment = false;
            }
            _ if comment => continue,
            '"' => quoted = !quoted,
            '#' if !quoted => {
                comment = true;
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

fn is_operator(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| matches!(b, b'<' | b'>' | b'=' | b'!'))
}

/// Where the closing brace of the top-level block `key` is, by byte. It reads the same tokens
/// as the parser, so a brace in a comment or quoted text is never taken for one.
pub fn block_end(text: &str, key: &str) -> Option<usize> {
    let mut depth = 0usize;
    // the last top-level key seen, to know which block a top-level brace opens
    let mut top_key = "";
    let mut in_key = false;
    for m in token_re().find_iter(text) {
        match m.as_str() {
            "\n" => {}
            t if t.starts_with('#') => {}
            "{" => {
                if depth == 0 {
                    in_key = top_key == key;
                }
                depth += 1;
            }
            "}" => {
                depth = depth.checked_sub(1)?;
                if depth == 0 && in_key {
                    return Some(m.start());
                }
            }
            t if depth == 0 && !is_operator(t) => top_key = t,
            _ => {}
        }
    }
    None
}

fn tokenize(text: &str) -> Vec<(&str, usize)> {
    let mut tokens = Vec::new();
    let mut line = 1;
    for m in token_re().find_iter(text) {
        let tok = m.as_str();
        if tok == "\n" {
            line += 1;
        } else if !tok.starts_with('#') {
            tokens.push((tok, line));
        }
    }
    tokens
}

/// Each file parsed once, with the broken braces found in it, until the tool changes a file.
fn parsed(file: &Path) -> Result<(Arc<Block>, Arc<Vec<String>>)> {
    type Held = (u64, HashMap<PathBuf, (Arc<Block>, Arc<Vec<String>>)>);
    static ONE: Mutex<Option<Held>> = Mutex::new(None);
    let now = crate::files::writes();
    {
        let mut held = ONE.lock().unwrap_or_else(|e| e.into_inner());
        if held.as_ref().map_or(true, |(at, _)| *at != now) {
            *held = Some((now, HashMap::new()));
        }
        if let Some(found) = held.as_ref().unwrap().1.get(file) {
            return Ok(found.clone());
        }
    }
    // parsed outside the lock, so other threads aren't held up; a race only parses it twice.
    let text = read(file)?;
    let mut problems = Vec::new();
    let block = parse_text(&text, &base_name(file), Some(&mut problems))?;
    let found = (Arc::new(block), Arc::new(problems));
    let mut held = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if held.as_ref().is_some_and(|(at, _)| *at == now) {
        held.as_mut()
            .unwrap()
            .1
            .insert(file.to_path_buf(), found.clone());
    }
    Ok(found)
}

/// Parses every file in these folders and their subfolders at once, so later reads of them are
/// already done.
pub fn read_ahead(folders: &[&str]) {
    let files: Vec<PathBuf> = folders
        .iter()
        .flat_map(|folder| list_all_files(&in_mod(&[folder])))
        .collect();
    files.par_iter().for_each(|file| {
        let _ = parsed(file);
    });
}

/// Like `parse` given a list it then ignores: broken braces don't stop it. The result is shared.
pub fn parse_shared(file: &Path) -> Result<Arc<Block>> {
    Ok(parsed(file)?.0)
}

/// Stops at the first broken brace, unless given a `problems` list to collect them in.
pub fn parse(file: &Path, problems: Option<&mut Vec<String>>) -> Result<Block> {
    let (block, found) = parsed(file)?;
    match problems {
        Some(list) => list.extend(found.iter().cloned()),
        None => {
            if let Some(first) = found.first() {
                return Err(Failure(first.clone()));
            }
        }
    }
    Ok((*block).clone())
}

pub fn parse_text(text: &str, name: &str, mut problems: Option<&mut Vec<String>>) -> Result<Block> {
    let tokens = tokenize(text);
    let mut root = Block::default();
    let mut open: Vec<(String, String, usize, Vec<Node>)> = Vec::new();
    let mut pos = 0;

    macro_rules! fail {
        ($msg:expr) => {
            if let Some(ref mut list) = problems {
                list.push(format!("{name}:{}", $msg));
            } else {
                return Err(Failure(format!("{name}:{}", $msg)));
            }
        };
    }

    let push_node =
        |open: &mut Vec<(String, String, usize, Vec<Node>)>, root: &mut Block, node: Node| {
            if let Some(top) = open.last_mut() {
                top.3.push(node);
            } else {
                root.add(node);
            }
        };

    while pos < tokens.len() {
        let (token, line) = tokens[pos];
        pos += 1;

        if token == "}" {
            if let Some((key, op, start_line, nodes)) = open.pop() {
                let node = Node::new(key, op, Value::Block(Block::new(nodes)), start_line == line);
                push_node(&mut open, &mut root, node);
            } else {
                fail!(format!("{line}: unexpected }}"));
            }
            continue;
        }
        if token == "{" {
            fail!(format!("{line}: unexpected {{"));
            open.push((String::new(), "=".to_string(), line, Vec::new()));
            continue;
        }
        if pos >= tokens.len() || !is_operator(tokens[pos].0) {
            push_node(&mut open, &mut root, Node::bare(token));
            continue;
        }

        let op = tokens[pos].0;
        if pos + 1 >= tokens.len() {
            fail!(format!("{line}: {token} has no value"));
            break;
        }
        let (val_tok, val_line) = tokens[pos + 1];
        pos += 2;

        if val_tok == "{" {
            open.push((token.to_string(), op.to_string(), val_line, Vec::new()));
        } else {
            push_node(
                &mut open,
                &mut root,
                Node::new(token, op, Value::Text(val_tok.to_string()), false),
            );
        }
    }

    if let Some((key, _, line, _)) = open.last() {
        fail!(format!("{line}: {key} is never closed"));
    }
    while let Some((key, op, _, nodes)) = open.pop() {
        let node = Node::new(key, op, Value::Block(Block::new(nodes)), false);
        push_node(&mut open, &mut root, node);
    }

    Ok(root)
}

/// Turns a Block back into lines of indented script.
pub fn render(block: &Block, depth: usize, spaced: bool) -> Vec<String> {
    let tabs = "\t".repeat(depth);
    let mut lines = Vec::new();
    for (index, node) in block.nodes.iter().enumerate() {
        let next_to_block = index > 0 && (node.is_block() || block.nodes[index - 1].is_block());
        if spaced && next_to_block {
            lines.push(String::new());
        }
        if !node.is_block() || node.inline {
            lines.push(format!("{tabs}{}", render_inline(node)));
            continue;
        }
        let space_inside = SPACED_BLOCKS.contains(&node.key.as_str()) || is_template(node);
        let op = node.op.as_deref().unwrap_or("=");
        lines.push(format!("{tabs}{} {op} {{", node.key));
        if let Some(inner) = node.as_block() {
            lines.extend(render(inner, depth + 1, space_inside));
        }
        lines.push(format!("{tabs}}}"));
    }
    lines
}

pub fn render_inline(node: &Node) -> String {
    let Some(op) = node.op.as_deref() else {
        return node.key.clone();
    };
    match &node.value {
        Some(Value::Text(v)) => format!("{} {op} {v}", node.key),
        Some(Value::Block(b)) => format!("{} {op} {{ {} }}", node.key, inline_contents(b)),
        None => node.key.clone(),
    }
}

/// A block's entries on one line, without the braces.
fn inline_contents(block: &Block) -> String {
    block
        .nodes
        .iter()
        .map(render_inline)
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn same_block(first: &Block, second: &Block) -> bool {
    inline_contents(first) == inline_contents(second)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Block {
        parse_text(text, "test", None).unwrap()
    }

    #[test]
    fn comments_after_values_and_braces_are_dropped() {
        let b = parsed("a = 1 # one\nb = 2# no space\nc = { # opens\n\td = 3 # } not a brace\n} # closes\n# e = 4\n");
        assert_eq!(b.get("a"), Some("1"));
        assert_eq!(b.get("b"), Some("2"));
        assert_eq!(b.get_block("c").get("d"), Some("3"));
        assert_eq!(b.get("e"), None);
        assert_eq!(b.nodes.len(), 3);
    }

    #[test]
    fn a_hash_in_quotes_is_text() {
        let b = parsed("name = \"GFX # 1\" # comment\n");
        assert_eq!(b.get("name"), Some("\"GFX # 1\""));
    }

    #[test]
    fn a_comment_on_the_last_line_without_a_newline() {
        let b = parsed("a = { b = 1 }\n# end");
        assert_eq!(b.get_block("a").get("b"), Some("1"));
    }

    #[test]
    fn stripping_keeps_quotes_and_lines() {
        let text = "set_country_flag = a # set_country_flag = b\n# clr_country_flag = c\nname = \"x # y\" # z\n";
        assert_eq!(
            strip_comments(text),
            "set_country_flag = a \n\nname = \"x # y\" \n"
        );
    }

    #[test]
    fn a_brace_only_in_a_comment_is_still_missing() {
        assert!(parse_text("a = { # }\n", "test", None).is_err());
    }
}
