//! Template chains from templates/config/ai_chains.txt: each chain is a set of steps that only go
//! forward, crossed with lines, variants and options. This turns them into AI templates and checks
//! them with the measured match formula. See FORMAT-ai-chains.md.
//!
//! Split by stage: `read`, `expand`, `convert`, `write`, `reasons`, `check`, `report`, `fit`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::chains::{change, known_icons, xp_factor};
use crate::conflicts::{percent, Conflicts, Group};
use crate::files::{exists, in_mod, list_files};
use crate::logic::{Condition, Fact};
use crate::match_div::{clean_num, list_units, match_score, Division};
use crate::pdx::{parse, render, same_block, setting, setting_block, Block, Failure, Node, Result};

mod check;
mod convert;
mod expand;
mod fit;
mod read;
mod reasons;
mod report;
mod write;

pub use check::*;
pub use convert::*;
pub use expand::*;
pub use fit::*;
pub use read::*;
pub use reasons::*;
pub use report::*;
pub use write::*;
