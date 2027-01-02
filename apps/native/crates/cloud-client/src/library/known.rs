//! What this Mac remembers of each Library it keeps in step, and how it signs
//! what it moves there.
use pm_environment::{here, words::HERE};
use crate::{
    Error, Result,
    person::{Keys, NoKey, base64url},
    wire::{ExtensionCloudId, ExtensionId, Uuid, library::StoreItem},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// One workspace's Library as this Mac last left it. Written after the thing it
/// tells of was done: a crash before that finds it done and writes it then.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Known {
    /// It is kept in step. What follows is from when that began.
    pub on: bool,
    /// The Library's extensions that are or were on this Mac: one of them
    /// that is gone was removed here, any other is new.
    pub present: BTreeSet<ExtensionCloudId>,
    /// Those the person removed from this Mac alone: they come back only when
    /// they are added.
    pub away: BTreeSet<ExtensionCloudId>,
    /// Since when one of them is missing, in seconds.
    pub missing: BTreeMap<ExtensionCloudId, u64>,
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

/// This Mac in the Libraries of one account.
#[derive(Debug)]
pub struct ThisMac {
    profile: PathBuf,
    account: String,
    pub keys: Keys,
}
impl ThisMac {
    pub fn new(profile: &Path, account: &str, keys: Keys) -> Self {
        Self { profile: profile.to_owned(), account: account.to_owned(), keys }
    }
    pub fn at(&self, workspace: &Uuid) -> Memory {
        let name = Sha256::digest(format!("{}.{workspace}", self.account));
        let file: String = name.iter().map(|b| format!("{b:02x}")).collect();
        Memory(self.profile.join("cloud/library").join(file + ".json"))
    }
    /// Whether this Mac may ask to be approved by itself: the first time only,
    /// whatever the person said then.
    pub fn asks_once(&self) -> bool {
        let folder = self.profile.join("cloud/library");
        let name: String = Sha256::digest(&self.account).iter().map(|b| format!("{b:02x}")).collect();
        fs::create_dir_all(&folder).and_then(|()| fs::File::create_new(folder.join(name + ".asked"))).is_ok()
    }
    /// The header that says this Mac sent exactly this request, good once the
    /// person approved it.
    pub(crate) fn signs(&self, method: &str, path: &str, body: &[u8]) -> Option<(&'static str, String)> {
        let key = Some(&self.keys.sync).filter(|key| key.exists())?;
        let time = now().as_millis();
        let body: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
        let message = ["powermove-mac", "1", &self.account, &time.to_string(), method, path, &body].join("\n");
        let signature = key.sign(message.as_bytes(), "").ok()?;
        Some(("X-Powermove-Mac", format!("{}.{time}.{}", base64url(&key.public().ok()?), base64url(&signature))))
    }
}
/// What this Mac remembers of one workspace's Library.
#[derive(Debug)]
pub struct Memory(PathBuf);
impl Memory {
    /// Whether it is kept in step here, by what was last heard.
    pub fn on(&self) -> bool {
        self.known().is_ok_and(|known| known.on)
    }
    pub(super) fn known(&self) -> Result<Known> {
        match fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| Error::Here(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Known::default()),
            Err(e) => Err(Error::Here(e.to_string())),
        }
    }
    pub(super) fn keep(&self, known: &Known) -> Result<()> {
        let write = || -> std::io::Result<()> {
            let folder = self.0.parent().unwrap_or(Path::new("."));
            fs::create_dir_all(folder)?;
            let writing = self.0.with_extension("writing");
            let mut file = fs::File::create(&writing)?;
            file.write_all(&serde_json::to_vec_pretty(known)?)?;
            file.sync_all()?;
            fs::rename(&writing, &self.0)?;
            fs::File::open(folder)?.sync_all()
        };
        write().map_err(|e| Error::Here(e.to_string()))
    }
}
impl From<NoKey> for Error {
    fn from(why: NoKey) -> Self {
        eprintln!("[library] {HERE}'s key: {why:?}");
        Self::Here(here!("This Mac can’t keep a key of its own, so extensions can’t sync here.").into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::person::Pretend;
    use std::sync::Arc;
    #[test]
    fn a_mac_asks_by_itself_once_for_each_account() {
        let folder = std::env::temp_dir().join(format!("pm-asks-{}", std::process::id()));
        let mac = |account: &str| {
            let keys = Keys { person: Arc::new(Pretend::default()), sync: Arc::new(Pretend::default()) };
            ThisMac::new(&folder, account, keys)
        };
        assert!(mac("sam").asks_once() && mac("ada").asks_once());
        assert!(!mac("sam").asks_once());
        fs::remove_dir_all(folder).unwrap();
    }
}
