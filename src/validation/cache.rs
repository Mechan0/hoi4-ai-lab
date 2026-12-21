//! Reusable run scores before pooling and fitting.
use super::{Report, FLAG_FILES};
use crate::files::in_mod;
use sha1::{Digest, Sha1};
use std::fs;
use std::path::{Path, PathBuf};

fn stamp(hash: &mut Sha1, file: &Path, meta: &fs::Metadata) -> Option<()> {
    hash.update(file.as_os_str().as_encoded_bytes());
    hash.update(meta.len().to_le_bytes());
    hash.update(
        meta.modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .to_le_bytes(),
    );
    Some(())
}

fn tree(hash: &mut Sha1, folder: &Path) -> Option<()> {
    let mut files = fs::read_dir(folder)
        .ok()?
        .collect::<std::io::Result<Vec<_>>>()
        .ok()?;
    files.sort_by_key(|f| f.file_name());
    for entry in files {
        let meta = entry.metadata().ok()?;
        if meta.is_symlink() {
            return None;
        }
        if meta.is_dir() {
            tree(hash, &entry.path())?;
        } else {
            stamp(hash, &entry.path(), &meta)?;
        }
    }
    Some(())
}

/// Inputs shared by all campaigns in this invocation.
pub(super) fn inputs() -> Option<Sha1> {
    if std::env::var_os("OWB_NO_REPORT_CACHE").is_some() {
        return None;
    }
    let mut hash = Sha1::new();
    hash.update(fs::read(std::env::current_exe().ok()?).ok()?);
    for folder in ["common", "history", "templates"] {
        tree(&mut hash, &in_mod(&[folder]))?;
    }
    for file in ["definition.csv", "provinces.bmp", "adjacencies.csv"] {
        let path = in_mod(&["map", file]);
        stamp(&mut hash, &path, &fs::metadata(&path).ok()?)?;
    }
    if let Ok(game) = crate::run::find_game(None) {
        if let Ok(bytes) = fs::read(game.join("common/defines/00_defines.lua")) {
            hash.update(bytes);
        }
    }
    hash.update(serde_json::to_vec(FLAG_FILES.get()?).ok()?);
    Some(hash)
}

#[derive(PartialEq)]
pub(super) struct Entry {
    path: PathBuf,
    key: String,
}

impl Entry {
    pub(super) fn new(inputs: Option<&Sha1>, saves: &[PathBuf]) -> Option<Self> {
        let mut hash = inputs?.clone();
        let folder = saves.first()?.parent()?.canonicalize().ok()?;
        let id = Sha1::digest(folder.as_os_str().as_encoded_bytes());
        for file in saves {
            stamp(
                &mut hash,
                file.file_name()?.as_ref(),
                &fs::metadata(file).ok()?,
            )?;
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/report-cache")
            .join(format!("{id:x}.bin"));
        Some(Self {
            path,
            key: format!("{:x}", hash.finalize()),
        })
    }

    pub(super) fn read(&self) -> Option<Report> {
        let bytes = fs::read(&self.path).ok()?;
        let (header, body) = bytes.split_at_checked(40)?;
        let digest = Sha1::new()
            .chain_update(&self.key)
            .chain_update(body)
            .finalize();
        if header != format!("{digest:x}").as_bytes() {
            return None;
        }
        serde_json::from_slice(&zstd::stream::decode_all(body).ok()?).ok()
    }

    pub(super) fn write(&self, report: &Report) -> std::io::Result<()> {
        let body = zstd::stream::encode_all(serde_json::to_vec(report)?.as_slice(), 1)?;
        let digest = Sha1::new()
            .chain_update(&self.key)
            .chain_update(&body)
            .finalize();
        let temp = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        fs::create_dir_all(self.path.parent().unwrap())?;
        fs::write(&temp, [format!("{digest:x}").as_bytes(), &body].concat())?;
        fs::rename(temp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_cache_tracks_saves_and_model_and_rejects_damage() {
        let dir = std::env::temp_dir().join(format!(
            "owb-report-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let mut saves = vec![dir.join("a")];
        fs::write(&saves[0], b"one").unwrap();
        let entry = |model: &[u8], saves: &[PathBuf]| {
            let mut entry = Entry::new(Some(&Sha1::new().chain_update(model)), saves).unwrap();
            entry.path = dir.join("cache.bin");
            entry
        };
        let original = entry(b"model", &saves);
        let mut report = Report::default();
        report
            .flags
            .entry("NCR".into())
            .or_default()
            .insert("flag".into(), 7);
        report.exchange.points[0] = 0.025125663423055937;
        original.write(&report).unwrap();
        let reused = entry(b"model", &saves).read().unwrap();
        assert_eq!(report.flags, reused.flags);
        assert_eq!(report.exchange.points, reused.exchange.points);
        assert!(entry(b"changed", &saves).read().is_none());
        saves.push(dir.join("b"));
        fs::write(&saves[1], b"two").unwrap();
        assert!(entry(b"model", &saves).read().is_none());
        fs::write(&saves[0], b"replacement").unwrap();
        assert!(entry(b"model", &saves[..1]).read().is_none());
        fs::write(&original.path, b"truncated").unwrap();
        assert!(original.read().is_none());
        original.write(&report).unwrap();
        assert!(original.read().is_some());
        for file in saves {
            fs::remove_file(file).unwrap();
        }
        fs::remove_file(original.path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
