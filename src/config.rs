//! Reads `templates/config/ai_conversions.txt`.

use std::path::PathBuf;

use indexmap::IndexMap;

use crate::files::{base_name, config_path, nation_triggers_path, template_root};
use crate::pdx::{parse, Block, Failure, Node, Result, Value};

/// One army type, such as skaters.
#[derive(Debug, Clone)]
pub struct Army {
    pub focus: String,
    pub unit: String,
    pub equipment: String,
    pub templates: Option<String>,
    pub conversions: Vec<Block>,
    pub permanent: bool,
    pub available: Option<Block>,
    pub score: Block,
    pub research: Block,
    pub factories: String,
    /// Converted into by tech, such as super mutant civilization, not picked as an army focus:
    /// no focus flag, and none of the army type machinery.
    pub by_tech: bool,
}

impl Army {
    pub fn from_node(node: &Node) -> Result<Self> {
        Self::read(node, false)
    }

    /// One of `by_tech`: only templates and conversions.
    pub fn by_tech_from_node(node: &Node) -> Result<Self> {
        let army = Self::read(node, true)?;
        if army.templates.is_none() {
            return Err(Failure(format!(
                "{}: {} has no templates",
                base_name(&config_path()),
                army.focus
            )));
        }
        Ok(army)
    }

    fn read(node: &Node, by_tech: bool) -> Result<Self> {
        let cfg_name = base_name(&config_path());
        let fail = |msg: String| Failure(format!("{cfg_name}: {msg}"));

        let settings = node.as_block().cloned().unwrap_or_default();
        let focus = node.key.clone();
        let needed = |key: &str| -> Result<String> {
            match settings.get(key) {
                Some(v) => Ok(v.to_string()),
                None if by_tech => Ok(String::new()),
                None => Err(fail(format!("{focus} has no {key}"))),
            }
        };
        let unit = needed("unit")?;
        let equipment = needed("equipment")?;
        let templates = settings.get("templates").map(str::to_string);
        let conversions: Vec<Block> = settings
            .all("conversion")
            .filter_map(|n| n.as_block().cloned())
            .collect();
        let permanent = settings.get("permanent") == Some("yes");
        let available = settings.get_block_ref("available").cloned();
        let score = settings.get_block("score");
        let research = settings.get_block("research");
        let factories = settings.get("factories").unwrap_or("2").to_string();

        if templates.is_none() && !conversions.is_empty() {
            return Err(fail(format!("{focus} has a conversion but no templates")));
        }
        if templates.is_some() && conversions.is_empty() {
            return Err(fail(format!("{focus} has no conversion")));
        }
        for conversion in &conversions {
            if conversion.get("suffix").is_none()
                || conversion
                    .get_block("replace_with")
                    .get("default")
                    .is_none()
            {
                return Err(fail(format!(
                    "every conversion of {focus} needs a suffix and a default replace_with"
                )));
            }
        }
        if available.is_some() && score.get("base").is_none() {
            return Err(fail(format!("{focus} needs a score with a base")));
        }

        Ok(Self {
            focus,
            unit,
            equipment,
            templates,
            conversions,
            permanent,
            available,
            score,
            research,
            factories,
            by_tech,
        })
    }

    /// None for an army that is only built new, without converting infantry into it.
    pub fn template_file(&self) -> Option<PathBuf> {
        self.templates.as_ref().map(|t| {
            template_root()
                .join("common")
                .join("ai_templates")
                .join(format!("{t}.txt"))
        })
    }
}

/// The army types, and the nations expected to pick them.
pub struct Config {
    pub armies: Vec<Army>,
    /// Conversions picked by tech instead of an army focus.
    pub by_tech: Vec<Army>,
    /// Nations that must pick an army type, such as BOS with power armour, or field certain units.
    pub expected: IndexMap<String, String>,
    pub expected_units: IndexMap<String, Vec<String>>,
    pub unique_tags: Vec<String>,
}

impl Config {
    pub fn load() -> Result<Self> {
        let cfg_file = config_path();
        let cfg_name = base_name(&cfg_file);
        let config = parse(&cfg_file, None)?;
        let mut armies = Vec::new();
        for node in &config.get_block("armies").nodes {
            armies.push(Army::from_node(node)?);
        }
        let mut by_tech = Vec::new();
        for node in &config.get_block("by_tech").nodes {
            by_tech.push(Army::by_tech_from_node(node)?);
        }

        let mut expected = IndexMap::new();
        let mut expected_units = IndexMap::new();
        for node in &config.get_block("expected").nodes {
            match &node.value {
                Some(Value::Block(b)) => {
                    expected_units.insert(
                        node.key.clone(),
                        b.keys().into_iter().map(str::to_string).collect(),
                    );
                }
                Some(Value::Text(val)) => {
                    if armies.iter().any(|a| &a.focus == val) {
                        expected.insert(node.key.clone(), val.clone());
                    } else {
                        return Err(Failure(format!(
                            "{cfg_name}: {} is expected to pick {val}, which is not an army type",
                            node.key
                        )));
                    }
                }
                None => {}
            }
        }

        let mut unique_tags = Vec::new();
        let triggers = parse(&nation_triggers_path(), None)?;
        let unique_block = triggers.get_block("ai_has_unique_army");
        for node in unique_block.walk() {
            if node.key == "original_tag" {
                if let Some(val) = node.as_text() {
                    unique_tags.push(val.to_string());
                }
            }
        }

        Ok(Self {
            armies,
            by_tech,
            expected,
            expected_units,
            unique_tags,
        })
    }

    /// Everything chains can convert into: army types, then the conversions picked by tech.
    pub fn converting(&self) -> impl Iterator<Item = &Army> {
        self.armies.iter().chain(self.by_tech.iter())
    }

    pub fn focuses(&self) -> Vec<String> {
        self.armies.iter().map(|a| a.focus.clone()).collect()
    }
}
