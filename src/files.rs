//! Where the mod's files are, and how to read and write them.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, OnceLock};

static MOD_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Locates the mod root: checks `OWB_MOD_ROOT`, then walks up from the current directory
/// or executable directory until `templates/config/ai_conversions.txt` or `descriptor.mod` is found.
pub fn mod_root() -> &'static Path {
    MOD_ROOT
        .get_or_init(|| {
            if let Ok(env_root) = std::env::var("OWB_MOD_ROOT") {
                let p = PathBuf::from(env_root);
                if p.exists() {
                    return p;
                }
            }
            let candidates = [
                std::env::current_dir().ok(),
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf)),
            ];
            for start in candidates.into_iter().flatten() {
                let mut cur = start.as_path();
                loop {
                    if cur
                        .join("templates")
                        .join("config")
                        .join("ai_conversions.txt")
                        .exists()
                        || cur.join("descriptor.mod").exists()
                    {
                        return cur.to_path_buf();
                    }
                    match cur.parent() {
                        Some(parent) => cur = parent,
                        None => break,
                    }
                }
            }
            // fallback matching scripts/hoi4-ai-lab layout
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    return dir.join("..").join("..");
                }
            }
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        })
        .as_path()
}

pub fn in_mod(parts: &[&str]) -> PathBuf {
    let mut path = mod_root().to_path_buf();
    for part in parts {
        for sub in part.split('/') {
            path.push(sub);
        }
    }
    path
}

pub fn template_root() -> PathBuf {
    in_mod(&["templates", "ai-conversions"])
}
pub fn config_path() -> PathBuf {
    in_mod(&["templates", "config", "ai_conversions.txt"])
}
pub fn nation_triggers_path() -> PathBuf {
    in_mod(&["common", "scripted_triggers", "ai_nation_triggers.txt"])
}
pub fn tokens_path() -> PathBuf {
    in_mod(&["common", "synchronized_dynamic_tokens", "tokens.txt"])
}
pub fn focus_effects_path() -> PathBuf {
    in_mod(&["common", "scripted_effects", "ai_template_effects.txt"])
}
pub fn focus_effects_generated_path() -> PathBuf {
    in_mod(&["common", "scripted_effects", "ai_army_focus_effects.txt"])
}

pub fn exists(file: &Path) -> bool {
    file.exists()
}

pub fn base_name(file: &Path) -> String {
    file.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn relative(file: &Path) -> String {
    file.strip_prefix(mod_root())
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Drops the BOM and Windows line endings, so the rest of the tool only sees `\n`.
pub fn read(file: &Path) -> io::Result<String> {
    let bytes = fs::read(file)?;
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => err.into_bytes().into_iter().map(|b| b as char).collect(),
    };
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    Ok(text.replace("\r\n", "\n"))
}

/// Exact equivalent of Node's `fs.readFileSync(file, 'latin1')`.
pub fn read_latin1(file: &Path) -> io::Result<String> {
    let bytes = fs::read(file)?;
    Ok(bytes.into_iter().map(|b| b as char).collect())
}

/// A file from the mod's `common`, `events` and `history` folders, with its text.
pub struct ModText {
    pub path: PathBuf,
    /// read as Latin-1, so no byte is lost or changed, with `#` comments taken out, so
    /// commented-out script isn't counted; the scans only look for ASCII names
    pub text: String,
}

impl ModText {
    /// Whether the file is somewhere under this folder of the mod, such as `common/decisions`.
    pub fn under(&self, folder: &str) -> bool {
        self.path
            .starts_with(in_mod(&folder.split('/').collect::<Vec<_>>()))
    }
}

/// Counts the tool's own writes and deletes. Every mod file it changes goes through `write` or
/// `remove`, so a cache made at an older count may be out of date.
static WRITES: AtomicU64 = AtomicU64::new(0);

pub fn writes() -> u64 {
    WRITES.load(AtomicOrdering::Relaxed)
}

/// Every `.txt` file in the mod's `common`, `events` and `history` folders, shared by every scan
/// that searches their text. Read once, and again only after the tool changes a file.
pub fn mod_texts() -> Arc<Vec<ModText>> {
    static ONE: Mutex<Option<(u64, Arc<Vec<ModText>>)>> = Mutex::new(None);
    let mut held = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, texts)) = held.as_ref() {
        if *at == writes() {
            return texts.clone();
        }
    }
    let mut out = Vec::new();
    for folder in ["common", "events", "history"] {
        for path in list_all_files(&in_mod(&[folder])) {
            if let Ok(text) = read_latin1(&path) {
                let text = crate::pdx::strip_comments(&text);
                out.push(ModText { path, text });
            }
        }
    }
    let texts = Arc::new(out);
    *held = Some((writes(), texts.clone()));
    texts
}

/// Writes Windows line endings, like the rest of the mod.
pub fn write(file: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let normalized = text.replace("\r\n", "\n").replace('\n', "\r\n");
    WRITES.fetch_add(1, AtomicOrdering::Relaxed);
    fs::write(file, normalized)
}

pub fn remove(file: &Path) -> io::Result<()> {
    WRITES.fetch_add(1, AtomicOrdering::Relaxed);
    fs::remove_file(file)
}

fn is_text(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".txt")
}

pub fn compare(first: &str, second: &str) -> Ordering {
    first.cmp(second)
}

fn by_name(first: &str, second: &str) -> Ordering {
    first.to_lowercase().cmp(&second.to_lowercase())
}

/// The `.txt` files directly in a folder, in the order the game loads them.
pub fn list_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if ft.is_file() && is_text(&name) {
                Some(name)
            } else {
                None
            }
        })
        .collect();

    names.sort_by(|a, b| by_name(a, b));
    names.into_iter().map(|name| folder.join(name)).collect()
}

/// The `.txt` files in a folder and all its subfolders.
pub fn list_all_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(read_dir) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = read_dir.flatten().collect();
    entries.sort_by(|a, b| {
        by_name(
            &a.file_name().to_string_lossy(),
            &b.file_name().to_string_lossy(),
        )
    });

    let mut files = Vec::new();
    for entry in entries {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            files.extend(list_all_files(&path));
        } else if is_text(&entry.file_name().to_string_lossy()) {
            files.push(path);
        }
    }
    files
}
