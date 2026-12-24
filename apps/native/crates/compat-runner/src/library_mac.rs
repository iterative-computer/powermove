//! The person's own Library at this Mac, for keeping it in step with their
//! others ([`pm_cloud_client::library`]): its folders through their one
//! writer, and deleting as Settings does it. What only the running app knows
//! is a [`Running`].
use crate::{shared_mac::{By, no_thread, roomy, take}, store_host, store_install};
use pm_cloud_client::{
    Cloud,
    library::{Folders, Syncing, ThisMac},
    person::{Key, Person},
    shared::{Account, Take, Taken},
    transfer::Transfer,
};
use pm_kernel::KernelHandle;
use std::{path::PathBuf, sync::Arc, time::Duration};

/// How long files are left alone before they are sent: past an editor's save
/// and an agent's edit.
pub const STILL: Duration = Duration::from_secs(30);

pub trait Running: Send + Sync {
    /// As [`Folders::quiet`].
    fn quiet(&self) -> bool;
    /// The extension `id` went to the archive; `store`: its listing there.
    fn removed(&self, id: &str, store: Option<&str>);
    /// As [`Folders::changed`].
    fn changed(&self);
}

pub struct OwnLibrary {
    /// Signed for by `mac` ([`Cloud::from_mac`]).
    pub cloud: Cloud,
    pub account: Account,
    /// The person's, which asks them.
    pub key: Arc<dyn Key>,
    pub mac: Arc<ThisMac>,
    pub profile: PathBuf,
    pub kernel: KernelHandle,
    pub app: Arc<dyn Running>,
    pub transfer: Transfer,
    pub still: Duration,
}
impl OwnLibrary {
    /// Blocks as long as `work` does, on a thread of its own: never on the
    /// main thread.
    pub fn with<T: Send>(
        &self,
        by: By,
        work: impl FnOnce(&Syncing<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        roomy(|| {
            let person = Person {
                cloud: &self.cloud,
                account: &self.account.id,
                key: &*self.key,
            };
            work(&Syncing {
                cloud: &self.cloud,
                profile: &self.profile,
                account: &self.account,
                person: (by == By::Person).then_some(person),
                mac: &self.mac,
                folders: self,
                transfer: &self.transfer,
                still: self.still,
            })
        })
        .map_err(no_thread)?
    }
}
impl Folders for OwnLibrary {
    fn quiet(&self) -> bool {
        self.app.quiet()
    }
    fn take(&self, wanted: &Take<'_>) -> Result<Taken, String> {
        take(&self.profile, wanted)
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        let folder = self.profile.join("extensions").join(id);
        if std::fs::symlink_metadata(&folder).is_err() {
            return Ok(());
        }
        let store = store_host::marker(&folder)
            .and_then(|marker| marker["repoId"].as_str().map(str::to_owned));
        store_install::archive(&self.kernel, &self.profile, id).map_err(|e| {
            store_install::said(e, "Its files couldn’t be moved to the archive.")
        })?;
        self.app.removed(id, store.as_deref());
        Ok(())
    }
    fn changed(&self) {
        self.app.changed();
    }
}
