//! Hashes the mod files so saves from different versions can be told apart.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::files::{in_mod, list_all_files, relative};

/// The folders whose changes can change what the AI does.
const FOLDERS: &[&str] = &["common", "history", "events"];
const VERSION_FILE: &str = "version.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub id: String,
    pub files: BTreeMap<String, String>,
}

fn hash_of(data: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

/// A hash of every file the AI reads, so runs can be told apart when the files changed between them.
pub fn current_version() -> Version {
    let all: Vec<PathBuf> = FOLDERS
        .iter()
        .flat_map(|folder| list_all_files(&in_mod(&[folder])))
        .collect();
    let files: BTreeMap<String, String> = all
        .par_iter()
        .filter_map(|file| {
            let bytes = fs::read(file).ok()?;
            Some((relative(file), hash_of(&bytes)))
        })
        .collect();
    let json = serde_json::to_string(&files).unwrap_or_default();
    let id = hash_of(json.as_bytes())[..8].to_string();
    Version { id, files }
}

pub fn write_version(folder: &Path, version: &Version) {
    if let Ok(json) = serde_json::to_string(version) {
        let _ = fs::write(folder.join(VERSION_FILE), json);
    }
}

/// Saves from before versions were kept have none.
pub fn version_of(save: &Path) -> Option<Version> {
    let file = save.parent()?.join(VERSION_FILE);
    let text = fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

/// Files that were added, removed or changed from one version to the other.
pub fn changed_files(older: &Version, newer: &Version) -> Vec<String> {
    let names: BTreeSet<&String> = older.files.keys().chain(newer.files.keys()).collect();
    names
        .into_iter()
        .filter(|name| older.files.get(*name) != newer.files.get(*name))
        .cloned()
        .collect()
}

/// The first 8 files, and how many more there are.
fn list_files_short(files: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = files.iter().take(8).map(|f| format!("   {f}")).collect();
    if files.len() > 8 {
        lines.push(format!("   and {} more", files.len() - 8));
    }
    lines
}

/// Warnings for saves played with files that differ from each other, or from the files now.
pub fn version_warnings(saves: &[PathBuf]) -> Vec<String> {
    let versions: Vec<Option<Version>> = saves.iter().map(|s| version_of(s)).collect();
    let known: Vec<&Version> = versions.iter().filter_map(Option::as_ref).collect();
    let mut lines = Vec::new();

    if known.len() < versions.len() {
        let missing = versions.len() - known.len();
        let verb = if missing == 1 { "doesn't" } else { "don't" };
        lines.push(format!(
            "{missing} of the saves {verb} say which files they were played with"
        ));
    }

    let ids: BTreeSet<&str> = known.iter().map(|v| v.id.as_str()).collect();
    if ids.len() > 1 {
        let first = known[0];
        if let Some(other) = known.iter().find(|v| v.id != first.id) {
            lines.push(format!(
                "These saves were played with {} different versions of the files, so they shouldn't be put together.",
                ids.len()
            ));
            lines.push("Some of the files that differ are".to_string());
            lines.extend(list_files_short(&changed_files(first, other)));
        }
    }

    if !known.is_empty() {
        let now = current_version();
        let mut changed = BTreeSet::new();
        for version in &known {
            for file in changed_files(version, &now) {
                changed.insert(file);
            }
        }
        if !changed.is_empty() {
            let list: Vec<String> = changed.into_iter().collect();
            lines.push(
                "The files have changed since then, and \"files\" is worked out from them as they are now. The changes are in"
                    .to_string(),
            );
            lines.extend(list_files_short(&list));
        }
    }

    if !lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// A short name for the version a run was played with, for picking runs.
pub fn version_name(save: &Path) -> String {
    version_of(save)
        .map(|v| v.id)
        .unwrap_or_else(|| "unknown files".to_string())
}
