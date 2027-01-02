//! A workspace's Library at this Mac. An extension is at home in one
//! workspace ([`Registry::home`]), whose Library has a line of it, and what is
//! on this Mac works whichever workspace is open.
//!
//! What the person does to those of a workspace goes to all their Macs, and
//! from there to everyone in it, by itself ([`Syncing::sync`]) and wherever
//! the plan has it, until they turn it off ([`Syncing::turn_off`]). A Mac of
//! theirs is one they approved ([`Keys`]). Their first needs no approval:
//! there is no other yet for it to reach ([`Synced::approve`]). What anyone
//! else did only shows ([`Synced::changed`], [`Synced::elsewhere`])
//! until the person takes it ([`Answers::take`]): nobody's code starts to run
//! here because they pushed it.
//!
//! Everything here blocks: call it from a worker, one at a time. Whatever
//! stopped, for an answer, a lost connection or because the app quit, the
//! next [`Syncing::sync`] goes on with. No step loses anything: a change goes
//! into a folder through the app's one writer, which keeps what it replaced
//! in the extension's history, and one removed goes to the archive.
mod known;
mod lines;
mod store;

use pm_environment::here;
pub use known::{Memory, Removed, ThisMac};

use crate::{
    Cloud, Error, Result,
    person::{Action, Keys, NoYes, Pair, Person},
    shared::{Account, Extension, Secret, Take, Taken},
    transfer::Transfer,
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        library::{Library, LibraryPeople, LibraryPush, LibraryReaders, Reaches, RemovedLine, StoreItem},
        people::Workspace,
        sync::{Exposure, ExtensionTree, Reader, blocks},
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

/// How often a sync starts over because someone else moved something.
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
    /// does. An error when it isn't there: it wasn't removed.
    fn remove(&self, id: &str) -> std::result::Result<(), String>;
    /// Folders or the registry changed: what runs is loaded again.
    fn changed(&self);
}

/// One workspace's Library at this Mac.
pub struct Syncing<'a> {
    pub workspace: &'a Uuid,
    /// What it is called.
    pub name: &'a str,
    /// The person's list of Store extensions goes with this one: they have one
    /// list, whichever of their workspaces they sync.
    pub store: bool,
    /// Signs as this Mac ([`Cloud::from_mac`]).
    pub cloud: &'a Cloud,
    pub profile: &'a Path,
    pub account: &'a Account,
    /// `None` where nobody is, as for an agent.
    pub person: Option<Person<'a>>,
    pub keys: &'a Keys,
    pub mac: &'a Memory,
    pub folders: &'a dyn Folders,
    pub transfer: &'a Transfer,
    /// How long files have been left alone before they are sent, and how
    /// long an extension is gone before that is a removal.
    pub still: Duration,
}

/// Whether this Mac keeps the person's part of the Library in step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Standing {
    /// The person turned it off, or the plan never had it here.
    #[default]
    Off,
    /// On the person's approved Macs, and this isn't one.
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
    /// Someone else took it out of the Library. It stays here.
    TakenOut,
    /// In words for the person.
    Because(String),
}
impl Kept {
    /// For the person to read.
    pub fn words(&self) -> &str {
        match self {
            Self::Secrets(_) => "Something in it looks like a password or a key.",
            Self::GuestChange => "It has a guest’s change that isn’t accepted yet.",
            Self::Blocked(_) => "An owner blocked this version, or one it was made from.",
            Self::StoreHasName => here!("The Store’s of this name is on this Mac, so this one stays away."),
            Self::TakenOut => here!("It was removed from the workspace. Yours stays on this Mac."),
            Self::Because(why) => why,
        }
    }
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
    /// Others changed these since: [`Answers::take`] has the person's yes.
    pub changed: BTreeSet<ExtensionCloudId>,
    /// In the Library and not on this Mac, to be added the same way.
    pub elsewhere: BTreeSet<ExtensionCloudId>,
    /// To ask the person; sync again with the answers. Everything else went
    /// on without them.
    pub asks: Vec<Asked>,
    /// Store extensions the person has on another Mac and not here, or in
    /// another release: installing them is the Store's to ask about.
    pub install: Vec<StoreItem>,
    /// What guests can't read until the person lets them, in the project.
    pub withheld: Vec<Exposure>,
    /// This Mac has to be approved before what it and the person's other Macs
    /// change reaches the other by itself.
    pub approve: bool,
    /// What another of theirs moved before it was approved: it comes here
    /// once this one is and the person says so.
    pub waits: BTreeSet<ExtensionId>,
    /// Something was in use or still being written: sync again soon.
    pub later: bool,
}
impl Synced {
    /// Nothing waits for anybody, and both sides are the same.
    pub fn settled(&self) -> bool {
        let Self { kept, asks, install, later, .. } = self;
        let nothing = !self.approve && kept.is_empty() && asks.is_empty() && install.is_empty() && self.changed.is_empty();
        self.standing == Standing::On && nothing && !later
    }
}

/// What only the person can say. An answer belongs to exactly what was shown
/// ([`Asked::id`]).
#[derive(Clone, Debug)]
pub enum Question {
    /// Before sync is on again: the person's Macs it is on for then, how many
    /// extensions are there, and whom a change to one of them reaches.
    TurnOn { workspace: String, macs: Vec<String>, extensions: usize, reaches: Reaches },
    /// Everyone in the workspace will be able to use these. The person signs.
    Share { extensions: Vec<Extension>, people: LibraryPeople },
    /// Whom a change to either copy then reaches, for one that is kept together
    /// with its copy in another workspace. The person signs.
    Together { extension: ExtensionId, reaches: Reaches },
    /// Guests who would see changes to these from now on.
    Readers(Vec<LibraryReaders>),
    /// Changes from a Mac that was let in by email, with no other Mac to
    /// approve it. A yes is for all that Mac does from now on. No `mac`: from
    /// one that isn't approved, and a yes is for what is named, as it is.
    FromMac { mac: Option<Uuid>, name: String, extensions: Vec<ExtensionId>, store: bool },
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
    /// Others' versions the person takes here, new ones too: each as it was
    /// shown.
    pub take: BTreeMap<ExtensionCloudId, Sha1>,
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
        let everyone = |people: &[Reader]| -> Vec<Value> {
            let all: BTreeSet<_> = people.iter().map(|who| (&who.id, &who.name, who.invited)).collect();
            all.into_iter().map(|(id, name, invited)| json!({ "id": id, "name": name, "invited": invited })).collect()
        };
        let workspaces = |people: &[LibraryPeople]| -> Vec<Value> {
            people.iter().map(|x| json!({ "name": x.name, "people": everyone(&x.people) })).collect()
        };
        match self {
            Self::Together { extension, reaches } => json!({
                "kind": "keepTogether", "extension": extension,
                "workspaces": workspaces(&reaches.people), "projects": projects(&reaches.readers),
            }),
            Self::TurnOn { workspace, macs, extensions, reaches } => {
                let people: Vec<_> = reaches.people.iter().flat_map(|x| everyone(&x.people)).collect();
                json!({
                    "kind": "turnOn", "workspace": workspace, "macs": macs, "extensions": extensions,
                    "people": people, "projects": projects(&reaches.readers),
                })
            }
            Self::Share { extensions, people } => json!({
                "kind": "share", "workspace": people.name, "extensions": extensions, "people": everyone(&people.people),
            }),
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

/// Where each extension on this Mac with files of the person's own is at home:
/// its id there, and the workspace (`None`: on this Mac only).
pub fn homes(profile: &Path) -> Result<BTreeMap<ExtensionId, (ExtensionCloudId, Option<Uuid>)>> {
    let registry = Registry::read(profile)?;
    let named = own_folders(profile).into_iter().filter_map(|(name, folder)| {
        let id = ExtensionCloudId::new(registry.find(&folder)?.cloud_id)?;
        let home = registry.home(id.as_str()).and_then(Uuid::new);
        Some((ExtensionId::new(name)?, (id, home)))
    });
    Ok(named.collect())
}
/// What came of [`Syncing::bring`].
#[derive(Clone, Debug)]
pub enum Brought {
    Done,
    Ask(Asked),
}
/// What `workspace` calls its copy of `own`: always the same, so that a copy
/// that stopped half way goes on as itself.
fn copy_of(own: &ExtensionCloudId, workspace: &Uuid) -> Result<ExtensionCloudId> {
    let hex: String = sha2::Sha256::digest(format!("{own} {workspace}")).iter().map(|b| format!("{b:02x}")).collect();
    let id = format!("ext_{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]);
    ExtensionCloudId::new(id).ok_or(Error::Unexpected)
}

/// Why a round ended early.
enum Stop {
    /// Someone else moved something first.
    Moved,
    Failed(Error),
}
impl<E: Into<Error>> From<E> for Stop {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}
type Step<T> = std::result::Result<T, Stop>;

/// Which workspaces the account has, `all` as the cloud lists them: what was
/// here before is at home in the one made with the account.
pub fn note_workspaces(profile: &Path, account: &str, all: &[Workspace]) -> Result<()> {
    let own = all.iter().find(|x| x.default).ok_or(Error::Unexpected)?;
    let known = Registry::read(profile)?;
    if known.account() == account && known.own_workspace() == Some(own.id.as_str()) {
        return Ok(());
    }
    let held = History::new(profile).lock()?;
    Registry::change(profile, &held, |registry| {
        registry.sign_in(account);
        registry.set_own_workspace(own.id.as_str());
        Ok(())
    })?;
    Ok(())
}

impl Syncing<'_> {
    fn get(&self) -> Result<Library> {
        self.transfer.ask(|_| self.cloud.library(self.workspace))
    }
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
            Error::Here(here!("Only a person at this Mac can approve this, with Touch ID or its password.").into())
        })?;
        person.yes(action, reason).map_err(|why| match why {
            NoYes::Cloud(error) => error,
            why => Error::Here(why.to_string()),
        })
    }

    /// On again, on all the person's Macs. Asks first, with whom that reaches,
    /// and the person signs. What this Mac has and what the others have are
    /// brought together by the next [`Syncing::sync`]. Someone alone, whose
    /// Macs aren't approved, is asked nothing.
    pub fn turn_on(&self, answers: &Answers) -> Result<Turned> {
        for _ in 0..TRIES {
            let library = self.get()?;
            if !library.included {
                return Err(Error::Here("Keeping extensions on all your computers needs a paid plan.".into()));
            }
            if library.on {
                return Ok(Turned::On);
            }
            let (reaches, signs) = (library.reaches(self.name), !library.macs.is_empty());
            let question = Question::TurnOn {
                workspace: self.name.into(),
                macs: library.macs.iter().map(|mac| mac.name.clone()).collect(),
                extensions: library.extensions.iter().filter(|line| line.removed.is_none()).count(),
                reaches: reaches.clone(),
            }
            .ask();
            let asks = signs || !reaches.is_empty();
            if self.person.is_none() || (asks && !answers.yes.contains(&question.id)) {
                return Ok(Turned::Ask(question));
            }
            let readers = reaches.shown();
            let action = Action::SyncLibrary { workspace: self.workspace.clone(), readers: readers.clone() };
            let yes = signs.then(|| self.signed(&action, "keep your extensions the same on all your computers"));
            match self.cloud.start_library(self.workspace, &readers, yes.transpose()?) {
                Ok(_) => return Ok(Turned::On),
                // Others read it by now: asked again, naming them. Or a first
                // Mac was approved meanwhile.
                Err(error) if matches!(error.code(), Some("changed" | "person_required")) => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Here("Who can use these extensions keeps changing. Try again in a moment.".into()))
    }
    /// Stops it on all the person's Macs. What was synced stays, on each and
    /// in the cloud. The person signs, once a Mac of theirs is approved.
    pub fn turn_off(&self) -> Result<()> {
        let library = self.get()?;
        if library.on {
            let action = Action::StopLibrarySync { workspace: self.workspace.clone() };
            let signs = !library.macs.is_empty();
            let yes = signs.then(|| self.signed(&action, "stop keeping your extensions the same on your computers"));
            self.cloud.stop_library(self.workspace, yes.transpose()?)?;
        }
        self.mac.keep(&Known::default())
    }
    /// The copies of `pair`, one of them here, go their own ways again, each
    /// as it is, on all the person's Macs. They sign for it.
    pub fn keep_separate(&self, pair: &Pair) -> Result<()> {
        if self.get()?.links.iter().any(|link| Pair::from(link) == *pair) {
            let action = Action::KeepSeparate { pair: pair.clone() };
            let yes = self.signed(&action, "keep the two copies of this extension separate")?;
            self.cloud.keep_separate(pair, yes)?;
        }
        self.heed(&self.get()?)
    }
    /// Lets `version`, which an owner blocked or which was made from one, run
    /// and be sent again. An owner's, who signs for it.
    pub fn allow(&self, version: &ExtensionTree) -> Result<()> {
        let action = Action::UnblockExtension {
            workspace: self.workspace.clone(),
            version: version.clone(),
        };
        let yes = self.signed(&action, "let this version of the extension run again")?;
        self.cloud.unblock(self.workspace, version, yes)?;
        self.heed(&self.get()?)
    }
    /// Gives this workspace the extension of this Mac's Library `own` calls:
    /// one that is only on this Mac is at home here from then on, and one from
    /// another workspace has a copy here, with an id of its own, kept
    /// `together` with it or separate. Everyone here can use it: the person
    /// signs. The same again goes on where a question or a no at the Mac
    /// stopped it.
    pub fn bring(&self, own: &ExtensionCloudId, together: bool, answers: &Answers) -> Result<Brought> {
        let absent = || Error::Here(here!("This extension isn’t on this Mac.").into());
        let registry = Registry::read(self.profile)?;
        let folder = registry.library_folder(None, own.as_str()).ok_or_else(absent)?;
        let name = folder.file_name().and_then(|name| name.to_str()).and_then(ExtensionId::new).ok_or_else(absent)?;
        let home = registry.home(own.as_str()).and_then(Uuid::new);
        let elsewhere = match home.filter(|home| home != self.workspace) {
            Some(home) if self.has(&home, own)? => Some(home),
            _ => None,
        };
        let kept = registry.together(self.workspace.as_str()).any(|(_, with)| with == own.as_str());
        if kept {
            return Ok(Brought::Done);
        }
        let id = match &elsewhere {
            Some(_) => copy_of(own, self.workspace)?,
            None => own.clone(),
        };
        let mut out = Synced { library: Some(self.get()?), ..Synced::default() };
        let theirs = |library: &Library| {
            let mut lines = library.extensions.iter().filter(|line| line.removed.is_none());
            lines.any(|line| line.extension_id == name && line.id != id)
        };
        if out.library.as_ref().is_some_and(theirs) {
            let why = format!("{} already has an extension called “{name}”.", self.name);
            return Err(Error::Here(why));
        }
        if let Some(asked) = self.add(&id, &name, &folder, answers, &mut out)? {
            return Ok(Brought::Ask(asked));
        }
        let Some(home) = elsewhere else {
            self.change_registry(|registry| {
                registry.set_home(own.as_str(), Some(self.workspace.as_str()));
                Ok(())
            })?;
            return Ok(Brought::Done);
        };
        if together {
            let pair = Pair {
                workspace_id: home,
                id: own.clone(),
                other_workspace_id: self.workspace.clone(),
                other_id: id.clone(),
            };
            let reaches = self.transfer.ask(|_| self.cloud.link_readers(&pair))?;
            let question = Question::Together { extension: name.clone(), reaches: reaches.clone() }.ask();
            if self.person.is_none() || (!reaches.is_empty() && !answers.yes.contains(&question.id)) {
                return Ok(Brought::Ask(question));
            }
            let readers = reaches.shown();
            let action = Action::KeepTogether { pair: pair.clone(), readers: readers.clone() };
            let yes = self.signed(&action, "keep the two copies of this extension together")?;
            self.cloud.keep_together(&pair, &readers, yes)?;
        }
        self.change_registry(|registry| {
            registry.put_team(self.workspace.as_str(), id.as_str(), name.as_str())?;
            if together {
                registry.keep_together(self.workspace.as_str(), id.as_str(), own.as_str());
            }
            Ok(())
        })?;
        Ok(Brought::Done)
    }
    /// Whether `workspace`, another of the person's, has the extension `id`.
    /// None they are in any more has anything of theirs.
    fn has(&self, workspace: &Uuid, id: &ExtensionCloudId) -> Result<bool> {
        match self.transfer.ask(|_| self.cloud.library(workspace)) {
            Ok(library) => Ok(library.extensions.iter().any(|line| line.id == *id && line.removed.is_none())),
            Err(error) if error.code() == Some("not_found") => Ok(false),
            Err(error) => Err(error),
        }
    }
    /// Takes `id` out of the workspace's Library, for everyone. Others who have
    /// it keep it; it goes from the person's own Macs, or from all but this one
    /// (`keep_here`).
    pub fn take_out(&self, id: &ExtensionCloudId, keep_here: bool) -> Result<()> {
        if keep_here {
            self.change_registry(|registry| {
                registry.set_home(id.as_str(), None);
                Ok(())
            })?;
        }
        for _ in 0..TRIES {
            let library = self.get()?;
            let line = library.extensions.iter().find(|line| line.id == *id && line.removed.is_none());
            let Some(line) = line else { return Ok(()) };
            let removed = vec![RemovedLine { id: id.clone(), from: line.commit }];
            let push = LibraryPush { removed, ..LibraryPush::default() };
            match self.transfer.ask(|_| self.cloud.push_library(self.workspace, &push, None)) {
                Err(error) if error.code() == Some("library_moved") => {}
                done => return done.map(drop),
            }
        }
        Err(Error::Here("It keeps changing. Try again in a moment.".into()))
    }
    /// This Mac's id, once the person approved it.
    fn approved(&self, library: &Library) -> Result<Option<Uuid>> {
        let mine = self.keys.fingerprint()?;
        let mac = library.macs.iter().find(|mac| Some(&mac.fingerprint) == mine.as_ref());
        Ok(mac.map(|mac| mac.id.clone()))
    }

    /// Brings this Mac and the cloud together: takes what the person's other
    /// Macs changed, sends what changed here. Where sync is off it learns which
    /// versions are blocked, which links ended and what others changed, takes
    /// only what the person asked for, and sends only what a copy kept
    /// together with one of these has already.
    pub fn sync(&self, answers: &Answers) -> Result<Synced> {
        let (mut out, mut moved) = (Synced::default(), BTreeSet::new());
        for _ in 0..TRIES {
            let library = self.get()?;
            self.heed(&library)?;
            out = Synced {
                sent: out.sent,
                arrived: out.arrived,
                removed: out.removed,
                ..Synced::default()
            };
            let (me, mut known) = (self.approved(&library)?, self.mac.known()?);
            out.standing = match library.on {
                true if !library.included && known.on => Standing::Paused,
                true if library.included && (me.is_some() || library.macs.is_empty()) => Standing::On,
                true if library.included => Standing::Elsewhere,
                _ => Standing::Off,
            };
            out.approve = out.standing == Standing::Elsewhere;
            let on = matches!(out.standing, Standing::On | Standing::Paused);
            if known.on != on {
                // Where it wasn't kept in step, what is missing here is no
                // reason to remove anything: it is new to this Mac.
                known = Known { on, ..Known::default() };
                self.mac.keep(&known)?;
            }
            out.library = Some(library);
            match self.round(me.as_ref(), &mut known, answers, &mut moved, &mut out) {
                Ok(()) => {
                    let here = own_folders(self.profile);
                    if on && known.forget(|id| here.contains_key(id.as_str())) {
                        self.mac.keep(&known)?;
                    }
                    out.gone = known.removed;
                    return Ok(out);
                }
                Err(Stop::Moved) => {}
                // Another Mac was approved meanwhile, the first one.
                Err(Stop::Failed(error)) if me.is_none() && error.code() == Some("mac_required") => {}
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
            let linked = |workspace: &str, copy: &str| {
                let mut copies = library.links.iter().map(|link| &link.other);
                copies.any(|x| x.workspace_id.as_str() == workspace && x.id.as_str() == copy)
            };
            // It names those with either copy here, and no others.
            let here = |workspace: &str, own: &str| [Some(workspace), registry.home(own)].contains(&Some(self.workspace.as_str()));
            (registry.all_together())
                .filter(|(workspace, copy, own)| here(workspace, own) && !linked(workspace, copy))
                .map(|(workspace, copy, _)| (workspace.to_owned(), copy.to_owned()))
                .collect()
        };
        let known = Registry::read(self.profile)?;
        if known.account() == self.account.id {
            for (workspace, copy) in ended(&known) {
                crate::shared::shelve(self.profile, &known, &workspace, &copy, &|take| self.folders.take(take))?;
            }
        }
        let changed = self.change_registry(|registry| {
            registry.sign_in(&self.account.id);
            let ended = ended(registry);
            for (workspace, copy) in &ended {
                registry.keep_separate(workspace, copy);
            }
            Ok(registry.note_blocked(library.workspace_id.as_str(), blocked) || !ended.is_empty())
        })?;
        if changed {
            self.folders.changed();
        }
        Ok(())
    }
}
/// The extensions on this Mac with files of their own, by name, wherever they
/// are at home.
fn own_folders(profile: &Path) -> BTreeMap<String, PathBuf> {
    folders(&registry::LIBRARY.map(|root| profile.join(root)))
}
