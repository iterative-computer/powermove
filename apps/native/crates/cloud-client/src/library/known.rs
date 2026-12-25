//! What this Mac remembers of the Library it keeps in step, and the key it
//! signs with. The key asks nobody anything: joining was the person's yes,
//! and the cloud lets the Mac go when theirs does.
use crate::{
    Error, Result,
    person::{Key, NoKey, base64url},
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid, library::StoreItem},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// One workspace's Library as this Mac last left it. Written after the thing it
/// tells of was done: a crash before that finds it done and writes it then.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Known {
    /// This Mac's id while it is one of the Library's.
    pub mac: Option<Uuid>,
    /// The Library's extensions that are or were on this Mac: one of them
    /// that is gone was removed here, any other is new.
    pub present: BTreeSet<ExtensionCloudId>,
    /// Those the person removed from this Mac alone: they come back only when
    /// they are added.
    pub away: BTreeSet<ExtensionCloudId>,
    /// Since when one of them is missing, in seconds.
    pub missing: BTreeMap<ExtensionCloudId, u64>,
    /// Where the lines were when this Mac joined: the person took these.
    pub had: BTreeMap<ExtensionCloudId, Sha1>,
    /// Macs let in by email whose changes the person takes here.
    pub accepted: BTreeSet<Uuid>,
    /// The Store extensions installed here when the list was last the same.
    pub store: Vec<StoreItem>,
    /// What a sync removed here, until it is back or forgotten.
    pub removed: BTreeMap<ExtensionId, Removed>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// When a removal on another Mac reached this one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Removed {
    /// What it is called.
    pub name: String,
    /// In milliseconds.
    pub at: i64,
    /// Installed from the Store, which has it still.
    pub store: bool,
}
/// How long a removal is told of.
const TOLD: Duration = Duration::from_secs(30 * 24 * 60 * 60);
impl Known {
    /// Notes that a sync removed `id` here, called `name`.
    pub fn gone(&mut self, id: &ExtensionId, name: String, store: bool) {
        self.removed.insert(id.clone(), Removed { name, at: now().as_millis() as i64, store });
    }
    /// Forgets the removals of what is here again, and old ones. Whether
    /// there were any.
    pub fn forget(&mut self, here: impl Fn(&ExtensionId) -> bool) -> bool {
        let (count, since) = (self.removed.len(), now().saturating_sub(TOLD).as_millis() as i64);
        self.removed.retain(|id, gone| gone.at >= since && !here(id));
        self.removed.len() != count
    }
}
pub(super) fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// This Mac in each workspace's Library: a key and a memory for every one.
pub struct Macs {
    profile: PathBuf,
    account: String,
    key: Box<dyn Fn(&str) -> Arc<dyn Key> + Send + Sync>,
}
impl std::fmt::Debug for Macs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Macs")
    }
}
impl Macs {
    /// `key`: the one kept under a name, which signs without asking
    /// (`Enclave::quiet`).
    pub fn new(
        profile: &Path,
        account: &str,
        key: impl Fn(&str) -> Arc<dyn Key> + Send + Sync + 'static,
    ) -> Self {
        Self { profile: profile.to_owned(), account: account.to_owned(), key: Box::new(key) }
    }
    pub fn at(&self, workspace: &Uuid) -> ThisMac {
        let name = format!("{}.{workspace}", self.account);
        let file: String = Sha256::digest(&name).iter().map(|b| format!("{b:02x}")).collect();
        ThisMac {
            account: self.account.clone(),
            file: self.profile.join("cloud/library").join(file + ".json"),
            key: (self.key)(&name),
        }
    }
}
/// This Mac, for one workspace's Library.
pub struct ThisMac {
    account: String,
    file: PathBuf,
    pub(super) key: Arc<dyn Key>,
}
impl std::fmt::Debug for ThisMac {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThisMac")
    }
}
impl ThisMac {
    /// Whether it joined and wasn't told otherwise since.
    pub fn joined(&self) -> bool {
        self.known().is_ok_and(|known| known.mac.is_some())
    }
    pub(super) fn known(&self) -> Result<Known> {
        match fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| Error::Here(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Known::default()),
            Err(e) => Err(Error::Here(e.to_string())),
        }
    }
    pub(super) fn keep(&self, known: &Known) -> Result<()> {
        let write = || -> std::io::Result<()> {
            let folder = self.file.parent().unwrap_or(Path::new("."));
            fs::create_dir_all(folder)?;
            let writing = self.file.with_extension("writing");
            let mut file = fs::File::create(&writing)?;
            file.write_all(&serde_json::to_vec_pretty(known)?)?;
            file.sync_all()?;
            fs::rename(&writing, &self.file)?;
            fs::File::open(folder)?.sync_all()
        };
        write().map_err(|e| Error::Here(e.to_string()))
    }
    /// The header that says this Mac sent exactly this request, once it
    /// joined.
    pub(crate) fn signs(&self, method: &str, path: &str, body: &[u8]) -> Option<(&'static str, String)> {
        let mac = self.known().ok()?.mac?;
        let time = now().as_millis();
        let body: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
        let message = ["powermove-mac", "1", mac.as_str(), &self.account, &time.to_string(), method, path, &body].join("\n");
        let signature = self.key.sign(message.as_bytes(), "").ok()?;
        Some(("X-Powermove-Mac", format!("{mac}.{time}.{}", base64url(&signature))))
    }
}
impl From<NoKey> for Error {
    fn from(why: NoKey) -> Self {
        eprintln!("[library] this Mac's key: {why:?}");
        Self::Here("This Mac can’t keep a key of its own, so extensions can’t sync here.".into())
    }
}
