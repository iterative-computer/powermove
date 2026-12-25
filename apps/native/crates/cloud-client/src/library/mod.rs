//! The person's own Library, the same on all their Macs: every extension in
//! it on a line of their own workspace, and which Store extensions they have.
//! It starts with one yes on each Mac ([`Syncing::turn_on`]) and then goes on
//! by itself ([`Syncing::sync`]). A team's extensions don't come this way:
//! those move only on a push and a pull.
//!
//! Everything here blocks: call it from a worker, one at a time. Whatever
//! stopped, for an answer, a lost connection or because the app quit, the
//! next [`Syncing::sync`] goes on with. No step loses anything: a change goes
//! into a folder through the app's one writer, which keeps what it replaced
//! in the extension's history, and one removed goes to the archive.
mod known;
mod lines;
mod store;

pub use known::{Removed, ThisMac};

use crate::{
    Cloud, Error, Result,
    person::{Action, NoYes, Person, base64url, fingerprint},
    shared::{Account, Extension, Secret, Take, Taken},
    transfer::Transfer,
    wire::{
        ExtensionCloudId, ExtensionId, Uuid,
        library::{Library, LibraryReaders, StoreItem, shown},
        sync::{Exposure, ExtensionTree, blocks},
    },
};
use known::Known;
use pm_ext_history::{
    Choices, Clash, History, folders,
    registry::{self, Registry},
};
use serde_json::{Value, json};
use sha2::Digest as _;
use std::{collections::{BTreeMap, BTreeSet}, path::{Path, PathBuf}, time::Duration};

/// How often a sync starts over because another Mac moved something.
const TRIES: usize = 5;

/// What only the app can do to the Library's folders.
pub trait Folders {
    /// Waits for a moment in which a running extension may change: nobody
    /// drags, plays or exports. `false` when there is none for now: the rest
    /// waits for the next sync.
    fn quiet(&self) -> bool;
    /// As [`crate::shared::Mac::take`].
    fn take(&self, take: &Take<'_>) -> std::result::Result<Taken, String>;
    /// Moves the Library's extension `id` to the archive, as deleting it
    /// does. Nothing to do when it is gone.
    fn remove(&self, id: &str) -> std::result::Result<(), String>;
    /// Folders or the registry changed: what runs is loaded again.
    fn changed(&self);
}

/// The account's Library at this Mac.
pub struct Syncing<'a> {
    /// Signed for by `mac` ([`Cloud::from_mac`]).
    pub cloud: &'a Cloud,
    pub profile: &'a Path,
    pub account: &'a Account,
    /// `None` where nobody is, as for an agent.
    pub person: Option<Person<'a>>,
    pub mac: &'a ThisMac,
    pub folders: &'a dyn Folders,
    pub transfer: &'a Transfer,
    /// How long files have been left alone before they are sent, and how
    /// long an extension is gone before that is a removal.
    pub still: Duration,
}

/// Whether this Mac keeps the Library in step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Standing {
    /// On no Mac.
    #[default]
    Off,
    /// On others, and not on this one.
    Elsewhere,
    /// The plan doesn't have it any more. Everything stays as it is, here
    /// and in the cloud, and goes on once the plan does.
    Paused,
    On,
}
/// Why an extension isn't sent, or what others have isn't here.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    /// Something in it looks like a password or a key.
    Secrets(Vec<Secret>),
    /// It holds a guest's change nobody accepted.
    GuestChange,
    /// An owner blocked this version, or one it was made from.
    Blocked(ExtensionTree),
    /// The Store's extension of this name is here, and the Library's isn't.
    StoreHasName,
    /// In words for the person.
    Because(String),
}
/// What a sync did, and what is left.
#[derive(Clone, Debug, Default)]
pub struct Synced {
    pub standing: Standing,
    /// The Library as the cloud has it now.
    pub library: Option<Library>,
    pub sent: BTreeSet<ExtensionId>,
    /// Taken from other Macs, new ones too.
    pub arrived: BTreeSet<ExtensionId>,
    /// Removed on another Mac, and now in this one's archive.
    pub removed: BTreeSet<ExtensionId>,
    /// Every removal of the last weeks that wasn't undone, for the person to
    /// see and to undo.
    pub gone: BTreeMap<ExtensionId, Removed>,
    pub kept: BTreeMap<ExtensionId, Kept>,
    /// To ask the person; sync again with the answers. Everything else went
    /// on without them.
    pub asks: Vec<Asked>,
    /// Store extensions the person has on another Mac and not here, or in
    /// another release: installing them is the Store's to ask about.
    pub install: Vec<StoreItem>,
    /// What guests can't read until the person lets them, in the project.
    pub withheld: Vec<Exposure>,
    /// Something was in use or still being written: sync again soon.
    pub later: bool,
}
impl Synced {
    /// Nothing waits for anybody, and both sides are the same.
    pub fn settled(&self) -> bool {
        let Self { kept, asks, install, later, .. } = self;
        self.standing == Standing::On && kept.is_empty() && asks.is_empty() && install.is_empty() && !later
    }
}

/// What only the person can say. An answer belongs to exactly what was shown
/// ([`Asked::id`]).
#[derive(Clone, Debug)]
pub enum Question {
    /// Before sync is on here: the person's other Macs in it, how many
    /// extensions are there, and whom a change to one of them reaches.
    TurnOn { macs: Vec<String>, extensions: usize, readers: Vec<LibraryReaders> },
    /// Guests who would see changes to these from now on.
    Readers(Vec<LibraryReaders>),
    /// Changes from a Mac that was let in by email, with no other Mac to
    /// approve it. A yes is for all that Mac does from now on.
    FromMac { mac: Uuid, name: String, extensions: Vec<ExtensionId>, store: bool },
    /// Changed here and on another Mac. [`Answers::extensions`].
    Conflicts(Vec<(Extension, Vec<Clash>)>),
}
#[derive(Clone, Debug)]
pub struct Asked {
    pub id: String,
    pub question: Question,
}
#[derive(Clone, Debug, Default)]
pub struct Answers {
    /// The questions ([`Asked::id`]) with a yes.
    pub yes: BTreeSet<String>,
    /// By the clash's own id.
    pub extensions: Choices,
}
impl Question {
    /// Everything it shows, for the agents' tools too. Names in it are other
    /// people's words.
    pub fn show(&self) -> Value {
        let projects = |readers: &[LibraryReaders]| -> Vec<Value> {
            let one = |x: &LibraryReaders| {
                let guests: BTreeSet<_> = x.guests.iter().map(|who| (&who.id, &who.name)).collect();
                let guests: Vec<_> = guests.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
                let extensions: Vec<_> = x.extensions.iter().map(|x| &x.extension_id).collect();
                json!({ "projectId": x.project_id, "name": x.name, "guests": guests, "extensions": extensions })
            };
            readers.iter().map(one).collect()
        };
        match self {
            Self::TurnOn { macs, extensions, readers } => {
                json!({ "kind": "turnOn", "macs": macs, "extensions": extensions, "projects": projects(readers) })
            }
            Self::Readers(readers) => json!({ "kind": "readers", "projects": projects(readers) }),
            Self::FromMac { mac, name, extensions, store } => {
                json!({ "kind": "fromMac", "mac": mac, "name": name, "extensions": extensions, "store": store })
            }
            Self::Conflicts(all) => {
                let one = |(extension, clashes): &(Extension, Vec<Clash>)| {
                    let files: Vec<_> = clashes.iter().map(|c| json!({ "id": c.id, "file": c.path })).collect();
                    json!({ "extension": extension, "files": files })
                };
                json!({ "kind": "conflicts", "extensions": all.iter().map(one).collect::<Vec<_>>() })
            }
        }
    }
    pub fn ask(self) -> Asked {
        let shown = self.show().to_string();
        let id = sha2::Sha256::digest(shown).iter().map(|b| format!("{b:02x}")).collect();
        Asked { id, question: self }
    }
}
/// What became of a yes or no.
#[derive(Clone, Debug)]
pub enum Turned {
    On,
    Ask(Asked),
}

/// Why a round ended early.
enum Stop {
    /// Another Mac moved something first.
    Moved,
    Failed(Error),
}
impl<E: Into<Error>> From<E> for Stop {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}
type Step<T> = std::result::Result<T, Stop>;

impl Syncing<'_> {
    fn history(&self) -> History {
        History::new(self.profile)
    }
    fn change_registry<T>(
        &self,
        change: impl FnOnce(&mut Registry) -> pm_ext_history::Result<T>,
    ) -> Result<T> {
        let held = self.history().lock()?;
        Ok(Registry::change(self.profile, &held, change)?)
    }
    /// The person's signature on exactly `action`, asked for now.
    fn signed(&self, action: &Action, reason: &str) -> Result<crate::person::Proof> {
        let person = self.person.ok_or_else(|| {
            Error::Here("Only a person at this Mac can approve this, with Touch ID or its password.".into())
        })?;
        person.yes(action, reason).map_err(|why| match why {
            NoYes::Cloud(error) => error,
            why => Error::Here(why.to_string()),
        })
    }

    /// Has this Mac keep the Library in step from now on. Asks once, with
    /// whom that reaches, and the person signs. What this Mac has and what
    /// the others have are brought together by the next [`Syncing::sync`].
    pub fn turn_on(&self, answers: &Answers) -> Result<Turned> {
        for _ in 0..TRIES {
            let library = self.transfer.ask(|_| self.cloud.library())?;
            if !library.included {
                return Err(Error::Here("Keeping your Library on all your Macs needs a paid plan.".into()));
            }
            let public = self.mac.key.public()?;
            if let Some(mac) = self.is_in(&library)? {
                if self.mac.known()?.mac != Some(mac) {
                    self.begin(&library)?;
                }
                return Ok(Turned::On);
            }
            let question = Question::TurnOn {
                macs: library.macs.iter().map(|mac| mac.name.clone()).collect(),
                extensions: library.extensions.iter().filter(|line| !line.removed).count(),
                readers: library.readers.clone(),
            }
            .ask();
            if self.person.is_none() || !answers.yes.contains(&question.id) {
                return Ok(Turned::Ask(question));
            }
            let readers = shown(&library.readers);
            let action = Action::SyncLibrary {
                fingerprint: fingerprint(&public),
                readers: readers.clone(),
            };
            let yes = self.signed(&action, "keep your Library the same on all your Macs")?;
            match self.cloud.join_library(&base64url(&public), &readers, yes) {
                Ok(joined) => {
                    self.begin(&joined.library)?;
                    return Ok(Turned::On);
                }
                // Others read it by now: asked again, naming them.
                Err(error) if error.code() == Some("changed") => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Here("Who can read your Library keeps changing. Try again in a moment.".into()))
    }
    /// Stops it on every Mac. What was synced stays, on each and in the
    /// cloud. The person signs.
    pub fn turn_off(&self) -> Result<()> {
        let library = self.transfer.ask(|_| self.cloud.library())?;
        if library.on {
            let action = Action::StopLibrarySync {
                workspace: library.workspace_id,
            };
            let yes = self.signed(&action, "stop keeping your Library the same on your Macs")?;
            self.cloud.stop_library(yes)?;
        }
        self.mac.keep(&Known::default())
    }
    /// The person's own extension `own` and the team's it is kept together
    /// with go their own ways again, each as it is, on all their Macs. The
    /// person signs for it.
    pub fn keep_separate(&self, own: &ExtensionCloudId) -> Result<()> {
        let library = self.transfer.ask(|_| self.cloud.library())?;
        if let Some(link) = library.links.iter().find(|link| link.id == *own) {
            let action = Action::KeepSeparate {
                own: own.clone(),
                workspace: link.team.workspace_id.clone(),
                team: link.team.id.clone(),
            };
            let yes = self.signed(&action, "keep your extension and the workspace’s apart")?;
            self.cloud.keep_separate(own, yes)?;
        }
        self.heed(&self.transfer.ask(|_| self.cloud.library())?)
    }
    /// Lets `version` of the person's own, which they blocked or made from
    /// one they did, run and be sent again. They sign for it.
    pub fn allow(&self, version: &ExtensionTree) -> Result<()> {
        let library = self.transfer.ask(|_| self.cloud.library())?;
        let action = Action::UnblockExtension {
            workspace: library.workspace_id.clone(),
            version: version.clone(),
        };
        let yes = self.signed(&action, "let this version of your extension run again")?;
        self.cloud.unblock(&library.workspace_id, version, yes)?;
        self.heed(&self.transfer.ask(|_| self.cloud.library())?)
    }
    /// This Mac's id in the Library, if it is one of its Macs.
    fn is_in(&self, library: &Library) -> Result<Option<Uuid>> {
        if !self.mac.key.exists() {
            return Ok(None);
        }
        let mine = fingerprint(&self.mac.key.public()?);
        let mac = library.macs.iter().find(|mac| mac.fingerprint == mine);
        Ok(mac.filter(|_| library.on).map(|mac| mac.id.clone()))
    }
    /// Starts from nothing in common: an extension only one side has is new
    /// to the other, never removed. The person took what is there now.
    fn begin(&self, library: &Library) -> Result<Known> {
        let known = Known {
            mac: self.is_in(library)?,
            had: library.extensions.iter().map(|line| (line.id.clone(), line.commit)).collect(),
            accepted: library.store.mac.iter().filter(|mac| mac.asks).map(|mac| mac.id.clone()).collect(),
            ..Known::default()
        };
        self.mac.keep(&known)?;
        Ok(known)
    }

    /// Brings this Mac and the cloud together: takes what other Macs changed,
    /// sends what changed here. Where sync is off it only learns which
    /// versions are blocked and which links ended.
    pub fn sync(&self, answers: &Answers) -> Result<Synced> {
        let mut out = Synced::default();
        for _ in 0..TRIES {
            let library = self.transfer.ask(|_| self.cloud.library())?;
            self.heed(&library)?;
            out = Synced {
                sent: out.sent,
                arrived: out.arrived,
                removed: out.removed,
                ..Synced::default()
            };
            let mine = self.is_in(&library)?;
            let mut known = self.mac.known()?;
            out.standing = match &mine {
                Some(_) if !library.included => Standing::Paused,
                Some(_) => Standing::On,
                None if library.on => Standing::Elsewhere,
                None => Standing::Off,
            };
            if mine.is_none() {
                // Stopped, or this Mac was removed. What it knew of the
                // Library is no reason to remove anything if it joins again.
                if known.mac.is_some() {
                    self.mac.keep(&Known::default())?;
                }
            } else if known.mac != mine {
                // It joined, and never heard.
                known = self.begin(&library)?;
            }
            out.library = Some(library);
            if out.standing != Standing::On {
                return Ok(out);
            }
            match self.round(&mut known, answers, &mut out) {
                Ok(()) => {
                    let here = own_folders(self.profile);
                    if known.forget(|id| here.contains_key(id.as_str())) {
                        self.mac.keep(&known)?;
                    }
                    out.gone = known.removed;
                    return Ok(out);
                }
                Err(Stop::Moved) => {}
                // The plan ended meanwhile.
                Err(Stop::Failed(error)) if error.code() == Some("plan_required") => {
                    out.standing = Standing::Paused;
                    return Ok(out);
                }
                Err(Stop::Failed(error)) => return Err(error),
            }
        }
        out.later = true;
        Ok(out)
    }
    /// What the cloud says of the Library, whether this Mac syncs it or not:
    /// a blocked version stops at once, and a link ended on another Mac ends
    /// here.
    fn heed(&self, library: &Library) -> Result<()> {
        let lines = library.extensions.iter().map(|line| &line.id);
        let blocked = blocks(lines, &library.blocked, &library.cleared);
        let ended = |registry: &Registry| -> Vec<(String, String)> {
            let linked = |workspace: &str, team: &str| {
                let mut teams = library.links.iter().map(|link| &link.team);
                teams.any(|x| x.workspace_id.as_str() == workspace && x.id.as_str() == team)
            };
            (registry.all_together())
                .filter(|(workspace, team, _)| !linked(workspace, team))
                .map(|(workspace, team, _)| (workspace.to_owned(), team.to_owned()))
                .collect()
        };
        let known = Registry::read(self.profile)?;
        if known.account() == self.account.id {
            for (workspace, team) in ended(&known) {
                crate::shared::shelve(self.profile, &known, &workspace, &team, &|take| self.folders.take(take))?;
            }
        }
        let changed = self.change_registry(|registry| {
            registry.sign_in(&self.account.id);
            registry.set_own_workspace(library.workspace_id.as_str());
            let ended = ended(registry);
            for (workspace, team) in &ended {
                registry.keep_separate(workspace, team);
            }
            Ok(registry.note_blocked(library.workspace_id.as_str(), blocked) || !ended.is_empty())
        })?;
        if changed {
            self.folders.changed();
        }
        Ok(())
    }
}
/// The Library's extensions with files of their own, by name.
fn own_folders(profile: &Path) -> BTreeMap<String, PathBuf> {
    folders(&registry::LIBRARY.map(|root| profile.join(root)))
}
