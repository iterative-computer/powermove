//! Read main's `Media Store` records (`Index/`, or the new engine's
//! content-addressed `keys/` + `objects/`) from an immutable checkpoint. Never
//! dereference external source links here: cloud availability belongs to the
//! platform adapter. Owned payloads are bounded, streamed and checksum verified.
use crate::snapshot::open_regular;
use anyhow::{Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct DiskMediaRecord {
    pub key: String,
    pub revision: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    pub owned_path: Option<PathBuf>,
    pub source_path: Option<PathBuf>,
    /// Complete record, including future fields. Keep with the checkpoint.
    pub raw: Value,
}
impl DiskMediaRecord {
    pub fn decode(raw: Value, root: &Path) -> Result<Self> {
        let text = |k| {
            raw.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| anyhow::anyhow!("invalid media index record"))
        };
        let key = text("key")?;
        ensure!(
            !key.is_empty()
                && key.len() <= 256
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b)),
            "invalid media key"
        );
        let sha256 = text("sha256")?;
        ensure!(
            sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid media digest"
        );
        let size = raw
            .get("size")
            .and_then(Value::as_u64)
            .filter(|s| *s < (1u64 << 53))
            .ok_or_else(|| anyhow::anyhow!("invalid media size"))?;
        ensure!(
            raw.get("mtime")
                .and_then(Value::as_f64)
                .is_some_and(f64::is_finite),
            "invalid media timestamp"
        );
        let (owned_path, source_path) = if raw.get("sourcePath").is_some() {
            let source = text("sourcePath")?;
            ensure!(
                Path::new(&source).is_absolute()
                    && !source.contains('\0')
                    && source.len() <= 16_384
                    && raw.get("file").is_none(),
                "invalid source link"
            );
            (None, Some(source.into()))
        } else {
            let file = text("file")?;
            let (hash, extension) = file
                .split_once('.')
                .ok_or_else(|| anyhow::anyhow!("invalid owned media name"))?;
            ensure!(
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && [
                        "png", "jpg", "webp", "gif", "mp4", "mov", "webm", "mp3", "wav", "ogg",
                        "flac", "bin"
                    ]
                    .contains(&extension),
                "invalid owned media name"
            );
            (Some(root.join(file)), None)
        };
        Ok(Self {
            key,
            revision: text("revision")?,
            mime: text("type")?,
            size,
            sha256,
            owned_path,
            source_path,
            raw,
        })
    }
}

/// Whether a regular file is at `path`, local or kept in iCloud (dataless).
/// Metadata only: never opens it, so it never starts a download. Linking a
/// cloud-only original is right: the app downloads it when it opens it, as
/// the original app did.
pub fn is_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

fn read_main_index(root: &Path) -> Result<Vec<DiskMediaRecord>> {
    let index = root.join("Index");
    match fs::symlink_metadata(&index) {
        Ok(m) => ensure!(m.is_dir(), "unsafe media index directory"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    }
    let mut records = Vec::new();
    for entry in fs::read_dir(&index)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(hash) = name.strip_suffix(".json") else {
            continue;
        };
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            continue;
        }
        let input = open_regular(&entry.path())?;
        ensure!(
            input.metadata()?.len() <= 256 * 1024,
            "media index record too large"
        );
        let mut bytes = Vec::new();
        input.take(256 * 1024 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 256 * 1024, "media index record too large");
        let raw = serde_json::from_slice(&bytes)?;
        let record = DiskMediaRecord::decode(raw, root)?;
        ensure!(
            format!("{:x}", Sha256::digest(record.key.as_bytes())) == hash,
            "media key index mismatch"
        );
        records.push(record);
    }
    Ok(records)
}

fn hex64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Read metadata only; owned paths refer to the live, read-only source profile.
pub fn read_link_index(metadata_root: &Path, source_root: &Path) -> Result<Vec<DiskMediaRecord>> {
    let mut records = read_main_index(metadata_root)?;
    let owned = fs::read_dir(source_root)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect::<Vec<_>>();
    for record in &mut records {
        if let Some(path) = &record.owned_path {
            record.owned_path = path.file_name().map(|name| source_root.join(name));
        }
        if record.owned_path.is_none() {
            record.owned_path = owned
                .iter()
                .find(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&format!("{}.", record.sha256)))
                })
                .cloned();
        }
    }
    let keys = metadata_root.join("keys");
    if keys.is_dir() {
        for entry in fs::read_dir(keys)? {
            let path = entry?.path();
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let raw: Value = serde_json::from_reader(open_regular(&path)?)?;
            let Some(key) = raw.get("key").and_then(Value::as_str) else {
                continue;
            };
            if records.iter().any(|r| r.key == key) {
                continue;
            }
            let Some(hash) = raw.get("hash").and_then(Value::as_str).filter(|h| hex64(h)) else {
                continue;
            };
            let Some(size) = raw.get("size").and_then(Value::as_u64) else {
                continue;
            };
            records.push(DiskMediaRecord {
                key: key.to_owned(),
                size,
                sha256: String::new(),
                revision: raw
                    .get("revision")
                    .and_then(Value::as_str)
                    .unwrap_or(hash)
                    .into(),
                mime: raw
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream")
                    .into(),
                owned_path: Some(source_root.join("objects").join(&hash[..2]).join(hash)),
                source_path: None,
                raw,
            });
        }
    }
    Ok(records)
}
