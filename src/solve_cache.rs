//! Remembers `Logic::possible` answers between runs, so a run after a small edit only solves the
//! questions whose conditions changed.
//!
//! Each answer is keyed by a 128-bit hash of the conditions and of everything else the encoding
//! reads (`implied` and `exclusive`). The file starts with a hash of the program itself, so a
//! rebuilt tool starts again from nothing instead of trusting answers from older code.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::files::in_mod;

/// Above this many answers, a save keeps only the ones this run used.
const MAX_ENTRIES: usize = 3_000_000;
const ENTRY: usize = 17;

struct Cache {
    answers: HashMap<u128, bool>,
    used: HashMap<u128, bool>,
    added: usize,
    hits: usize,
}

fn path() -> PathBuf {
    in_mod(&["scripts", "hoi4-ai-lab", "target", "possible-cache.bin"])
}

/// Changes whenever the program is rebuilt.
fn program_hash() -> u128 {
    let mut h = DefaultHasher::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(meta) = fs::metadata(&exe) {
            meta.len().hash(&mut h);
            if let Ok(time) = meta.modified() {
                time.hash(&mut h);
            }
        }
    }
    let first = h.finish();
    first.hash(&mut h);
    ((first as u128) << 64) | h.finish() as u128
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut answers = HashMap::new();
        if let Ok(bytes) = fs::read(path()) {
            if bytes.len() >= 16 && bytes[..16] == program_hash().to_le_bytes() {
                for chunk in bytes[16..].chunks_exact(ENTRY) {
                    let key = u128::from_le_bytes(chunk[..16].try_into().unwrap());
                    answers.insert(key, chunk[16] == 1);
                }
            }
        }
        Mutex::new(Cache {
            answers,
            used: HashMap::new(),
            added: 0,
            hits: 0,
        })
    })
}

/// Two different 64-bit hashes of the same thing.
pub fn key(feed: impl Fn(&mut DefaultHasher)) -> u128 {
    let mut first = DefaultHasher::new();
    feed(&mut first);
    let mut second = DefaultHasher::new();
    0x9e37_79b9_7f4a_7c15_u64.hash(&mut second);
    feed(&mut second);
    ((first.finish() as u128) << 64) | second.finish() as u128
}

pub fn get(key: u128) -> Option<bool> {
    let mut c = cache().lock().unwrap();
    let answer = c.answers.get(&key).copied()?;
    c.hits += 1;
    c.used.insert(key, answer);
    Some(answer)
}

pub fn put(key: u128, answer: bool) {
    let mut c = cache().lock().unwrap();
    c.answers.insert(key, answer);
    c.used.insert(key, answer);
    c.added += 1;
}

/// Writes the answers if anything was added. Prints how many came from the cache when
/// AI_TEMPLATES_CACHE_STATS is set.
pub fn save() {
    if CACHE_READY.get().is_none() {
        return;
    }
    let mut c = cache().lock().unwrap();
    if std::env::var_os("AI_TEMPLATES_CACHE_STATS").is_some() {
        eprintln!(
            "solver cache: {} answers reused, {} solved",
            c.hits, c.added
        );
    }
    if c.added == 0 {
        return;
    }
    if c.answers.len() > MAX_ENTRIES {
        c.answers = std::mem::take(&mut c.used);
    }
    let mut bytes = Vec::with_capacity(16 + c.answers.len() * ENTRY);
    bytes.extend_from_slice(&program_hash().to_le_bytes());
    for (key, answer) in &c.answers {
        bytes.extend_from_slice(&key.to_le_bytes());
        bytes.push(*answer as u8);
    }
    let file = path();
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let temp = file.with_extension("tmp");
    if fs::write(&temp, &bytes).is_ok() {
        let _ = fs::rename(&temp, &file);
    }
}

/// Set once the cache has been used, so `save` does nothing for commands that never solve.
pub static CACHE_READY: OnceLock<()> = OnceLock::new();
