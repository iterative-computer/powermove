//! Additive media migration types and verified object import.
use crate::{
    Result,
    indexeddb::Record,
    snapshot::{archive_attempt, check_space, copy_verified_length, hash_file, hash_file_counted},
};
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyRecord {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_blake3: Option<String>,
    pub hash: String,
    pub size: u64,
    #[serde(rename = "type")]
    pub mime: String,
    pub revision: String,
    pub at: f64,
    pub source: String,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum OwnerKind {
    Current,
    Trash,
    Take,
    Undo,
    Redo,
    Agent,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Availability {
    Original,
    ProxyOnly,
    Offline,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    /// Local manifest identifier only. Never print it in telemetry.
    pub owner: String,
    pub owner_kind: OwnerKind,
    pub key: String,
    #[serde(default)]
    pub legacy_id: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub original_blake3: Option<String>,
    #[serde(default)]
    pub source_path: Option<PathBuf>,
    #[serde(default)]
    pub playback_proxy: bool,
    #[serde(default)]
    pub playback_proxy_version: u64,
    #[serde(default)]
    pub poster: bool,
    pub before: Availability,
    /// Its original is in a folder macOS guards and couldn't be opened: denied,
    /// skipped or unanswered. It stays offline, with its source, for a relink.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreached: bool,
}
impl Reference {
    pub fn is_proxy(&self) -> bool {
        self.playback_proxy || self.playback_proxy_version > 0
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosureInput {
    /// Must name ALL six domains, even if a domain has zero references.
    pub inventoried: BTreeSet<OwnerKind>,
    pub references: Vec<Reference>,
}
impl ClosureInput {
    pub fn complete(&self) -> bool {
        [
            OwnerKind::Current,
            OwnerKind::Trash,
            OwnerKind::Take,
            OwnerKind::Undo,
            OwnerKind::Redo,
            OwnerKind::Agent,
        ]
        .into_iter()
        .all(|k| self.inventoried.contains(&k))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    VerifiedOriginal,
    ProxyOnly,
    AlreadyOffline,
    NewlyMissing,
    RegeneratePoster,
    /// Its original is in a folder the person didn't give access to (denied,
    /// skipped or unanswered) and nothing captured stands in. Offline, never
    /// blocking; it keeps its source for a relink or a later grant.
    NotReached,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosureEntry {
    pub reference: Reference,
    pub status: Status,
    pub original: Option<KeyRecord>,
    pub stored: Option<KeyRecord>,
    pub export_warning: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    /// Full source metadata stays in the private checkpoint, including unknown
    /// fields and external File metadata; host key JSON stays schema-compatible.
    pub source_record: Record,
    pub stored: Option<KeyRecord>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Complete,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pass {
    pub phase: Phase,
    pub snapshot: String,
    pub base_hash: String,
    pub records: BTreeMap<String, Imported>,
    /// Main's filesystem-backed media keys, separate from browser origins.
    #[serde(default)]
    pub disk_records: BTreeMap<String, KeyRecord>,
    pub closure: Vec<ClosureEntry>,
    pub blocked_owners: BTreeSet<String>,
    pub mapping_conflicts: BTreeSet<String>,
    pub cutover_ready: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Checkpoint {
    RecordPublished,
    ClosurePublished,
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn object_path(root: &Path, hash: &str) -> Result<PathBuf> {
    ensure!(valid_hash(hash), "invalid object hash");
    Ok(root.join("objects").join(&hash[..2]).join(hash))
}
fn verify_key(root: &Path, key: &KeyRecord) -> Result<()> {
    let (hash, size) = hash_file(&object_path(root, &key.hash)?)?;
    ensure!(
        hash == key.hash && size == key.size,
        "published media verification failed"
    );
    Ok(())
}

pub(crate) struct ImportInfo<'a> {
    pub(crate) key: &'a str,
    pub(crate) mime: &'a str,
    pub(crate) revision: Option<&'a str>,
    pub(crate) at: Option<f64>,
    pub(crate) expected: Option<&'a str>,
}
pub(crate) fn import_file(
    root: &Path,
    source: &Path,
    size: u64,
    info: ImportInfo<'_>,
) -> Result<KeyRecord> {
    let ImportInfo {
        key,
        mime,
        revision,
        at,
        expected,
    } = info;
    // A same-volume APFS import is a clone; a streamed copy checks space itself.
    if !crate::snapshot::clone_volume(source, root) {
        check_space(root, size)?;
    }
    let (hash, read_size) = hash_file_counted(source)?;
    ensure!(read_size == size, "source length changed");
    if let Some(expected) = expected {
        ensure!(hash == expected, "source BLAKE3 differs from reference");
    }
    let target = object_path(root, &hash)?;
    if !target.exists() {
        let temp = root.join("tmp").join(format!("{hash}.part"));
        // Only our migration lock holder can own this deterministic staging file.
        if temp.exists() {
            archive_attempt(&temp)?;
        }
        copy_verified_length(source, &temp, size)?;
        let (stored_hash, stored_size) = hash_file(&temp)?;
        ensure!(
            stored_hash == hash && stored_size == size,
            "copied object BLAKE3 mismatch"
        );
        fs::create_dir_all(target.parent().unwrap())?;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o400))?;
        fs::rename(&temp, &target)?;
        File::open(target.parent().unwrap())?.sync_all()?;
    }
    let record = KeyRecord {
        key: key.into(),
        path: None,
        sha256: None,
        expected_blake3: None,
        hash: hash.clone(),
        size,
        mime: mime.into(),
        revision: revision.filter(|s| !s.is_empty()).unwrap_or(&hash).into(),
        at: at.unwrap_or(0.0),
        source: "indexeddb".into(),
    };
    verify_key(root, &record)?;
    Ok(record)
}
