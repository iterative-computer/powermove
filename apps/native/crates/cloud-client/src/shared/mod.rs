//! A shared project from this Mac's side: [`Shared::push`], [`Shared::pull`]
//! and the look at who is ahead ([`Shared::check`]), all of them for the
//! branch this Mac is on. It joins what each part
//! already does: the project's local history (`pm-project-history`), the
//! extensions' (`pm-ext-history`), the merge (`pm_kernel::project_merge`) and
//! the cloud. What only the app can do, its open document and the folders of
//! its extensions, it asks of a [`Mac`].
//!
//! Everything here blocks, on the network and the disk: call it from a
//! worker. Nothing is remembered between two calls but what is on the disk,
//! so one that stopped, for a question or because the app quit, is simply
//! made again.
mod ask;
mod back;
mod branch;
mod check;
mod common;
mod copies;
mod guest;
mod lines;
mod loads;
pub mod lock;
pub mod media;
mod pull;
mod push;
pub mod render;
mod secrets;
mod small;
mod start;
mod together;
use pm_environment::here;
pub(crate) use together::{SHELF, from_shelf, shelve};

pub use ask::{
    Answers, Asked, Conflicts, Extension, FromHere, Joining, OldFile, Question, Reply, Secret, Side, Sides, font_clash,
};
pub use back::{Earlier, GoBack, WentBack};
pub use branch::{Cross, Removed};
pub use check::{Behind, Goes, Presence, Sends, State};
pub use guest::{GuestChange, Settled};
pub(crate) use lines::{author, fetch_line};
pub(crate) use secrets::in_extension;
pub use media::kept_files;
pub use pull::{Arrived, NotHere, Pull, Pulled, left_here};
pub use push::{Push, Pushed, Sent};
pub use start::{Found, receive};

use crate::{
    Cloud, Error, Result,
    person::{Action, NoYes, Person, Proof},
    transfer::Transfer,
    wire::{ExtensionCloudId, Uuid, sync::Refs},
};
use lock::{EXTENSIONS, Lock};
use pm_ext_history::{Author, Choices, Clash, History, ObjectId, registry::Registry};
use pm_model::shared_tree::Files;
use pm_project_history::{BranchId, ProjectHistory, Restore, SavedFile};
use pm_text::project_fonts::FontsLock;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The open document, and what is something else after any change to it.
pub struct Open {
    pub project: pm_model::Value,
    pub at: (u64, u64),
    /// Only the place for a project that isn't here yet: nobody can have
    /// changed it.
    pub arriving: bool,
}
/// An extension the project loads, with the folder's files as they are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub cloud_id: String,
    pub id: String,
    pub folder: PathBuf,
    /// The history its versions are kept in, which has `tree`.
    pub key: String,
    pub tree: ObjectId,
}
/// What the project uses now.
#[derive(Clone, Debug, Default)]
pub struct Uses {
    /// The `extensions.lock` that says so.
    pub lock: serde_json::Value,
    pub loaded: Vec<Loaded>,
    /// Used, and nowhere on this Mac.
    pub missing: Vec<String>,
    /// Those of `lock` the project's workspace gets under another id, with
    /// the next push. No version names them before that.
    pub joining: BTreeSet<ExtensionCloudId>,
}
/// A line to take into an extension's folder.
#[derive(Clone, Debug)]
pub struct Take<'a> {
    /// The folder its folder is in.
    pub root: &'a Path,
    pub id: &'a str,
    pub key: &'a str,
    /// The line, as its history calls it.
    pub line: &'a str,
    /// A change the project took back: where the folder still is exactly
    /// that, it gets the line's files.
    pub undone: Option<ObjectId>,
    pub choices: &'a Choices,
    pub by: &'a Author,
    pub message: &'a str,
}
/// A version of a project's own copy, in place of the one its folder has.
#[derive(Clone, Copy, Debug)]
pub struct Put<'a> {
    /// The folder its folder is in.
    pub root: &'a Path,
    pub id: &'a str,
    /// The history that has it.
    pub key: &'a str,
    /// `None`: it isn't here, and neither is anything in its place.
    pub tree: Option<ObjectId>,
    /// The version of others' it has all of.
    pub with: Option<ObjectId>,
    pub message: &'a str,
}
#[derive(Clone, Debug)]
pub enum Taken {
    /// The folder already has all of it.
    Nothing,
    Clashed(Vec<Clash>),
    Taken,
}

/// What only the app can do for a project, open in a window or not.
pub trait Mac {
    fn open(&self) -> std::result::Result<Open, String>;
    /// The same without its layers and all else that is long: what it says of
    /// itself. The whole of a big project takes a while to copy.
    fn says(&self) -> std::result::Result<Open, String> {
        self.open()
    }
    /// The last pull the open project holds
    /// ([`pm_project_history::undone::pulled`]).
    fn pulled(&self) -> std::result::Result<Option<ObjectId>, String>;
    /// The cloud its file says it is shared in (`pm_kernel::project_cloud`).
    fn cloud(&self) -> Option<String>;
    /// Makes `project` the open one, set in `fonts`, whose files are in the
    /// profile's font cache: in one undo step called `label`, or none where
    /// it is all that already. Unless it changed since `at`: then nothing
    /// happens and it is `false`.
    fn replace(
        &self,
        project: pm_model::Value,
        fonts: &FontsLock,
        label: &str,
        at: (u64, u64),
    ) -> std::result::Result<bool, String>;
    /// Makes another branch's project the open one, unless it changed since
    /// `cross.at`. That is no undo step: each branch has its own.
    fn cross(&self, cross: Cross<'_>) -> std::result::Result<bool, String>;
    /// Makes an earlier version the open one, as an edit of the person's,
    /// unless it changed since `at`.
    fn restore(&self, restore: Restore, at: (u64, u64)) -> std::result::Result<bool, String>;
    /// Saves what isn't, and waits until the file is a version in the
    /// project's history (while a pull is being finished: only saves).
    fn save(&self) -> std::result::Result<SavedFile, String>;
    /// Writes the file as the app holds the project, also when nothing was
    /// changed: opening it may have upgraded what an older file says.
    fn write(&self) -> std::result::Result<(), String>;
    /// Has the file it is saved in read again as a version, in place of the
    /// newest while only this Mac has that: a project just shared names the
    /// originals it links to, which it didn't before, and the small copies
    /// made of them since; and a pull's save has what was edited meanwhile.
    fn save_again(&self) -> std::result::Result<(), String>;
    /// `before`: the newest version's `extensions.lock`.
    fn uses(&self, before: &serde_json::Value) -> std::result::Result<Uses, String>;
    /// The fonts the project's text is set in, their files in the profile's
    /// font cache. `None` when they can't be asked for: the list stays.
    fn fonts(&self) -> std::result::Result<Option<FontsLock>, String>;
    /// Takes a line into a folder, through the one writer of extension
    /// folders. Finds nothing to do when it was done before.
    fn take(&self, take: &Take<'_>) -> std::result::Result<Taken, String>;
    /// Puts a version in a folder, through the same writer. What was edited
    /// there becomes one first.
    fn put(&self, put: &Put<'_>) -> std::result::Result<(), String>;
    /// Folders or the registry changed: what is loaded is looked at again.
    fn extensions_changed(&self);
    /// Makes the small copy of the video `source`, or finds the one made
    /// before; `None` when it gets none. `going` is told how far it is, 0 to
    /// 1, and says when to stop.
    fn small_copy(
        &self,
        source: &Path,
        going: &dyn Fn(f64) -> bool,
    ) -> std::result::Result<Option<PathBuf>, String>;
    /// The small copies of the open project's footage that came, by asset:
    /// played where the original isn't here.
    fn take_small(&self, copies: Vec<(String, PathBuf)>);
    /// Originals the project names are where it says they are now.
    fn files_arrived(&self) -> std::result::Result<(), String>;
}

/// Who is signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
}
/// Where a shared project is in the cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub project: Uuid,
    pub workspace: Uuid,
}

/// One project on this Mac, for one account. With nobody signed in the account
/// has no id: then only what this Mac does alone works ([`Shared::switch`],
/// [`Shared::merge`]...).
pub struct Shared<'a> {
    pub cloud: &'a Cloud,
    pub profile: &'a Path,
    pub account: &'a Account,
    /// The person at this Mac. `None` where nobody is, as for an agent: what
    /// needs them stays a question.
    pub person: Option<Person<'a>>,
    pub history: ProjectHistory,
    /// The branch that is asked about: the one on screen when it was. Where
    /// the project is on another by now, nothing is done. `None`: whichever
    /// this Mac is on.
    pub on: Option<BranchId>,
    pub mac: &'a dyn Mac,
    pub transfer: &'a Transfer,
}

/// Why something is not done yet, without being an error.
enum Stop {
    Failed(Error),
    Ask(Box<Asked>),
}
impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}
impl From<Asked> for Stop {
    fn from(asked: Asked) -> Self {
        Self::Ask(Box::new(asked))
    }
}
impl From<pm_project_history::Error> for Stop {
    fn from(error: pm_project_history::Error) -> Self {
        Self::Failed(error.into())
    }
}
impl From<pm_ext_history::Error> for Stop {
    fn from(error: pm_ext_history::Error) -> Self {
        Self::Failed(error.into())
    }
}
impl From<pm_project_history::Error> for Error {
    fn from(error: pm_project_history::Error) -> Self {
        Self::Here(error.to_string())
    }
}
impl From<pm_ext_history::Error> for Error {
    fn from(error: pm_ext_history::Error) -> Self {
        Self::Here(error.0)
    }
}
type Step<T> = std::result::Result<T, Stop>;

impl<'a> Shared<'a> {
    fn id(&self) -> &str {
        self.history.id()
    }
    fn extensions(&self) -> History {
        History::new(self.profile)
    }
    fn registry(&self) -> Result<Registry> {
        Ok(Registry::read(self.profile)?)
    }
    fn change_registry<T>(
        &self,
        change: impl FnOnce(&mut Registry) -> pm_ext_history::Result<T>,
    ) -> Result<T> {
        let held = self.extensions().lock()?;
        Ok(Registry::change(self.profile, &held, change)?)
    }
    /// Its file is shared in another Powermove's cloud.
    fn elsewhere(&self) -> bool {
        let pulled = self.mac.pulled().is_ok_and(|pulled| pulled.is_some());
        pm_environment::elsewhere(self.mac.cloud().as_deref(), pulled)
    }
    fn not_elsewhere(&self) -> Result<()> {
        match self.elsewhere() {
            true => Err(Error::Here(
                "This project is shared from another Powermove app. Make a copy to share it from this one.".into(),
            )),
            false => Ok(()),
        }
    }
    /// Where the project is in the cloud; `None` while it is only here.
    pub fn link(&self) -> Result<Option<Link>> {
        if self.elsewhere() {
            return Ok(None);
        }
        let sidecar = self.history.sidecar()?;
        let id = |text: Option<String>| text.and_then(Uuid::new);
        Ok(id(sidecar.cloud_project)
            .zip(id(sidecar.workspace))
            .map(|(project, workspace)| Link { project, workspace }))
    }
    fn linked(&self) -> Result<Link> {
        (self.link()?).ok_or_else(|| Error::Here("This project isn’t shared yet.".into()))
    }
    fn author(&self) -> Author {
        Author::person(Some(&self.account.name))
    }
    /// What was asked for on one branch is never done to another.
    fn still_on(&self) -> Result<()> {
        let now = self.history.branch()?;
        let Some(on) = self.on.as_ref().filter(|on| **on != now) else {
            return Ok(());
        };
        let name = |branch: &BranchId| self.name_of(branch).unwrap_or_else(|_| "a branch that is gone".into());
        Err(Error::Here(format!("This was for “{}”, and the project is on “{}” now. Nothing was done.", name(on), name(&now))))
    }
    /// Where the project is, and the refs of the branch that is asked about
    /// ([`Shared::look`]).
    fn refs(&self) -> Result<(Link, Refs)> {
        self.still_on()?;
        let refs = self.look(&self.linked()?)?;
        Ok((self.linked()?, refs))
    }
    fn refs_if_shared(&self) -> Result<(Option<Link>, Refs)> {
        if self.link()?.is_none() {
            return Ok((None, Refs::none()));
        }
        let (link, refs) = self.refs()?;
        Ok((Some(link), refs))
    }
    /// The refs of the branch this Mac is on ([`Shared::stand`]), and what
    /// they say to refuse from now on. Of a project someone moved, this Mac
    /// notes where it is now.
    fn look(&self, link: &Link) -> Result<Refs> {
        let refs = self.stand(link)?;
        let workspace = refs.workspace_id.clone().unwrap_or_else(|| link.workspace.clone());
        let link = &Link { project: link.project.clone(), workspace };
        let known = self.change_registry(|registry| {
            registry.sign_in(&self.account.id);
            Ok(registry.own_workspace().is_some())
        })?;
        if !known {
            // An extension's id means something only where it is at home.
            let all = self.transfer.ask(|_| self.cloud.workspaces())?;
            crate::library::note_workspaces(self.profile, &self.account.id, &all)?;
        }
        self.note_blocked(link, &refs)?;
        let branch = self.history.branch()?;
        let held: Vec<_> = refs.held.iter().map(|held| (held.id.as_str(), held.tree.0)).collect();
        self.change_registry(|registry| Ok(registry.held_there(self.id(), branch.as_str(), &held)))?;
        // Versions made from here on say whose they are.
        self.history.update_sidecar(|kept| {
            kept.me = Some(self.account.name.clone());
            kept.workspace = Some(link.workspace.to_string());
        })?;
        Ok(refs)
    }
    fn lock_of(&self, version: Option<ObjectId>) -> Result<Lock> {
        let Some(version) = version else {
            return Ok(Lock::default());
        };
        Lock::read(self.history.file(version, EXTENSIONS)?.as_deref())
    }
    /// Whether this Mac's newest version has `cloud` in its past.
    fn has(&self, cloud: ObjectId) -> Result<bool> {
        let Some(head) = self.history.head()? else {
            return Ok(false);
        };
        Ok(self.history.lacks(&[cloud])?.is_empty()
            && self.history.merge_base(head, cloud)? == Some(cloud))
    }
    /// Saves, and makes the newest version say which extensions and fonts it
    /// was saved with. An extension or font that changed by itself is a
    /// change of the project's too.
    fn save(&self, refs: &Refs) -> Result<Uses> {
        self.loads_follow()?;
        self.mac.save().map_err(Error::Here)?;
        let newest = || -> Result<(ObjectId, Files)> {
            let head = self.history.head()?.ok_or_else(|| Error::Here("Save the project first.".into()))?;
            Ok((head, self.history.files(head)?))
        };
        let (mut head, mut files) = newest()?;
        // A branch from before the project was shared doesn't say yet what
        // its footage is.
        if self.link()?.is_some() && !media::all_said(&files)? {
            self.mac.save_again().map_err(Error::Here)?;
            (head, files) = newest()?;
        }
        let before = lock_value(files.get(EXTENSIONS).map(Vec::as_slice));
        let mut uses = self.mac.uses(&before).map_err(Error::Here)?;
        let mut now = Lock::of(&uses.lock)?;
        let link = self.link()?;
        self.note_holds(&mut now, &Lock::of(&before)?, &uses, refs.role.is_guest(), link.as_ref())?;
        uses.lock = now.value();
        if let Some(link) = &link {
            let new = self.newcomers(link, refs, &now, &uses)?;
            let elsewhere = new.into_iter().filter(|new| new.elsewhere);
            uses.joining = elsewhere.map(|new| new.extension.cloud_id).collect();
            now.entries.retain(|id, _| !uses.joining.contains(id));
        }
        if let Some(taken) = self.took_the_librarys(&Lock::of(&before)?, &now, refs)? {
            files.insert(EXTENSIONS.into(), taken.bytes());
            match self.history.commit(Some(head), files.clone(), &self.author(), "Extensions and fonts") {
                Err(pm_project_history::Error::Moved) => return self.save(refs),
                made => head = made?.id(),
            }
        }
        let mut write = |name: &str, bytes: Vec<u8>| {
            let old = files.insert(name.to_owned(), bytes.clone());
            old.as_ref() != Some(&bytes)
        };
        let mut changed = write(EXTENSIONS, now.bytes());
        if let Some(fonts) = self.mac.fonts().map_err(Error::Here)? {
            let fonts = self.history.fonts_to_share(fonts)?;
            changed |= write(lock::FONTS, lock::canonical(&fonts.to_value()));
        } else if !files.contains_key(lock::FONTS) {
            files.insert(lock::FONTS.into(), lock::canonical(&FontsLock::default().to_value()));
            changed = true;
        }
        if changed {
            match self.history.commit(Some(head), files, &self.author(), "Extensions and fonts") {
                // Another save got in between.
                Err(pm_project_history::Error::Moved) => return self.save(refs),
                made => _ = made?,
            }
        }
        let trees = (uses.loaded.iter())
            .map(|found| (found.cloud_id.clone(), found.tree.to_string()))
            .collect();
        self.change_registry(|registry| registry.set_trees(self.id(), trees))?;
        Ok(uses)
    }
    /// The lock as it was when the library's version took the place of one
    /// the project held, where that was changed since: a version made from
    /// the held one has its guest's change, and this one isn't.
    fn took_the_librarys(&self, was: &Lock, now: &Lock, refs: &Refs) -> Result<Option<Lock>> {
        let history = self.extensions();
        let (mut lock, mut took) = (was.clone(), false);
        let Some(link) = self.link()? else {
            return Ok(None);
        };
        for line in &refs.extensions {
            let (Some(old), Some(new)) = (was.entries.get(&line.id), now.entries.get(&line.id)) else {
                continue;
            };
            if old.hold.is_none() || new.hold.is_some() || new.tree == line.tree {
                continue;
            }
            let library = self.library(Some(&link.workspace), &line.id, &line.extension_id)?;
            // Added to the library, it is in there: a member says yes to that.
            if !history.has_had(&library.key, old.tree.0)? {
                let mut entry = new.clone();
                entry.set_tree(line.tree);
                lock.entries.insert(line.id.clone(), entry);
                took = true;
            }
        }
        Ok(took.then_some(lock))
    }
    /// The person's signature on exactly `action`, asked for now.
    fn signed(&self, action: &Action, reason: &str) -> Result<Proof> {
        let person = self.person.ok_or_else(|| {
            Error::Here(here!("Only a person at this Mac can approve this.").into())
        })?;
        person.yes(action, reason).map_err(|why| match why {
            NoYes::Cloud(error) => error,
            why => Error::Here(why.to_string()),
        })
    }
}
fn lock_value(bytes: Option<&[u8]>) -> serde_json::Value {
    bytes.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or_default()
}
