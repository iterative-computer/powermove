//! The Library on this Mac, for keeping it in step with the workspaces its
//! extensions are at home in ([`pm_cloud_client::library`]): its folders
//! through their one writer, and deleting as Settings does it. What only the
//! running app knows is a [`Running`].
use crate::{
    ext_write::{self, After, Commit, Version, Who},
    shared_mac::{By, no_thread, roomy, take},
    store_host, store_install,
};
use pm_cloud_client::{
    Cloud,
    library::{Folders, Syncing, ThisMac, note_workspaces},
    person::Person,
    shared::{Account, Take, Taken},
    transfer::Transfer,
    wire::{Uuid, people::Workspace},
};
use pm_ext_history::{History, registry};
use pm_kernel::KernelHandle;
use std::{path::{Path, PathBuf}, sync::Arc, time::Duration};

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

/// Puts the person's own extension `id`, which a sync removed from the
/// Library in `profile`, back as it was. The next sync has every Mac get it
/// again. Nothing to do when one of that name is there. Blocking.
pub fn put_back(profile: &Path, id: &str) -> Result<(), String> {
    let failed = |e: pm_ext_history::Error| e.0;
    let history = History::new(profile);
    let held = ext_write::hold(&history).map_err(failed)?;
    if library_folder(profile, id).is_some() {
        return Ok(());
    }
    let root = profile.join(registry::LIBRARY[1]);
    let folder = root.join(id);
    let key = pm_ext_history::key(&folder, id);
    let last = history.log(&key, usize::MAX).map_err(failed)?.into_iter().find(|v| v.tree != pm_ext_history::no_files());
    let tree = last.ok_or("Its files aren’t on this Mac any more.")?.tree;
    let fill = |staging: &Path| history.write_tree(&key, tree, staging).map_err(|e| std::io::Error::other(e.0));
    let after = After {
        key: key.clone(),
        version: Some(Version::Folder { who: Who::Person, message: "Put back".into(), always: true }),
        ..After::default()
    };
    ext_write::stage(&history, &held, &root, id, Commit::Swap, Some(&fill), Some(after))
        .map_err(ext_write::unchanged)
        .and_then(|write| write.complete(&held, |_| Ok(())))
        .map(drop)
        .map_err(|e| store_install::said(e, "It couldn’t be put back. Try again."))
}

/// The folder the Library loads `id` from.
fn library_folder(profile: &Path, id: &str) -> Option<PathBuf> {
    let mut folders = registry::LIBRARY.iter().rev().map(|root| profile.join(root).join(id));
    folders.find(|folder| std::fs::symlink_metadata(folder).is_ok())
}

pub struct OwnLibrary {
    /// Signs as `mac` ([`Cloud::from_mac`]).
    pub cloud: Cloud,
    pub account: Account,
    pub mac: Arc<ThisMac>,
    pub profile: PathBuf,
    pub kernel: KernelHandle,
    pub app: Arc<dyn Running>,
    pub transfer: Transfer,
    pub still: Duration,
}
impl OwnLibrary {
    /// The workspaces with a Library to read, the one made with the account
    /// first. Blocking.
    pub fn workspaces(&self) -> pm_cloud_client::Result<Vec<Workspace>> {
        let mut all = self.transfer.ask(|_| self.cloud.workspaces())?;
        note_workspaces(&self.profile, &self.account.id, &all)?;
        all.retain(|x| x.deleted_at.is_none() && !x.suspended);
        all.sort_by_key(|x| !x.default);
        Ok(all)
    }
    /// The one of `all` the list of Store extensions goes with.
    pub fn with_store<'w>(&self, all: &'w [Workspace]) -> Option<&'w Uuid> {
        all.iter().map(|x| &x.id).find(|id| self.mac.at(id).on())
    }
    /// Blocks as long as `work` does, on a thread of its own: never on the
    /// main thread. `store`: as [`Syncing::store`].
    pub fn with<T: Send>(
        &self,
        by: By,
        workspace: &Workspace,
        store: bool,
        work: impl FnOnce(&Syncing<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        roomy(|| {
            let person = Person {
                cloud: &self.cloud,
                account: &self.account.id,
                keys: &self.mac.keys,
            };
            work(&Syncing {
                workspace: &workspace.id,
                name: &workspace.name,
                store,
                cloud: &self.cloud,
                profile: &self.profile,
                account: &self.account,
                person: (by == By::Person).then_some(person),
                keys: &self.mac.keys,
                mac: &self.mac.at(&workspace.id),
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
        let store = library_folder(&self.profile, id)
            .and_then(|folder| store_host::marker(&folder))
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
