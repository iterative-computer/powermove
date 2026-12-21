use crate::{Error, Result, hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Exact shipped registry grammar. Deserialize validates before IDs reach paths.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ExtensionId(String);
impl ExtensionId {
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        if !(2..=64).contains(&id.len())
            || !id.as_bytes()[0].is_ascii_alphanumeric()
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(Error::Invalid("extension id"));
        }
        Ok(Self(id))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for ExtensionId {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        Self::new(s)
    }
}
impl From<ExtensionId> for String {
    fn from(id: ExtensionId) -> Self {
        id.0
    }
}

/// A release version as the registry accepts it (`^\d{1,6}\.\d{1,6}\.\d{1,6}$`),
/// compared as numbers: `01.2.0` is 1.2.0, and 1.10.0 is newer than 1.9.0.
/// Releases published with leading zeros keep working; this is the one
/// version rule for installs, updates and publishing on this Mac (the
/// cloud's publish check, `pm_services`' `release_version`, is the same rule).
pub fn release_version(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.');
    let mut out = [0; 3];
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 6 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}
/// Whether `next` is a newer release version than `installed`.
pub fn newer(next: &str, installed: &str) -> bool {
    matches!((release_version(next), release_version(installed)), (Some(n), Some(i)) if n > i)
}

/// Stable profile-scoped key; never derive it from a release, panel or PID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataStoreIdentity {
    pub extension: ExtensionId,
    pub key: String,
    pub schema: u32,
}
impl DataStoreIdentity {
    pub fn new(profile_namespace: &str, extension: ExtensionId) -> Result<Self> {
        if profile_namespace.is_empty() {
            return Err(Error::Invalid("profile namespace"));
        }
        let mut h = Sha256::new();
        h.update(b"powermove.store-data.v1\0");
        for s in [profile_namespace, extension.as_str()] {
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        }
        Ok(Self {
            extension,
            key: hex(&h.finalize()),
            schema: 1,
        })
    }
    pub fn kernel_storage_key(&self) -> String {
        format!("ext.{}", self.extension.as_str())
    }
    /// UUID spelling for a WKWebsiteDataStore registry adapter. Full key stays
    /// authoritative; adapters must detect truncated UUID collisions.
    pub fn webkit_uuid(&self) -> Result<String> {
        if self.key.len() != 64 || !self.key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid("data store key"));
        }
        let k = &self.key;
        Ok(format!(
            "{}-{}-{}-{}-{}",
            &k[..8],
            &k[8..12],
            &k[12..16],
            &k[16..20],
            &k[20..32]
        ))
    }
}
