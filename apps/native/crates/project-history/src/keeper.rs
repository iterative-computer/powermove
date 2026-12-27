//! Makes a version of every save, on a thread of its own: a save never waits
//! for its version, and a version that can't be made never fails a save. It
//! reads the bytes the save wrote, through the file the kernel still holds
//! open, so a later save doesn't change what this one's version says.
//!
//! A project file opened whose bytes aren't the ones the newest version was
//! read from was saved without this history (by an older app, or on another
//! Mac) and becomes a version before anything else does.
//!
//! The app saves only when someone asks, a person or an agent, so each save
//! is worth keeping. Two that wait for this thread one after the other, by
//! the same author, become one version: an agent saving faster than versions
//! are made leaves the last of them. What a person reads is grouped further
//! ([`ProjectHistory::sessions`]).
//!
//! A version that can't be written, on a full disk, is tried again until it
//! is; [`Keeper::versioned`] says which project's file is still ahead of its
//! history.
//!
//! Once per launch, what no history needs is taken from the profile's fonts.
use crate::{
    before, brought::{self, At, Unasked}, fonts, Author, Committed, Error, Files, ObjectId, Placed, ProjectHistory, Result, SAVED,
    SAVED_OUTSIDE, SavedFile, media::Saving, new_project_id, place, said::Said, storage, usable_id,
};
use pm_ext_history::{History, registry::Registry};
use pm_kernel::Origin;
use pm_kernel::library::LibraryStore;
use pm_kernel::project_files::{Finds, ProjectFileSeen, ProjectFiles, Seen, Sources};
use pm_kernel::project_io::FileVersion;
use pm_model::shared_tree::{self, Facts, Media, Sequence};
use pm_model::{Document, Value, asset_order, container};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant, SystemTime},
};

/// How soon a version that can't be made yet is tried again: because of a pull
/// being finished always, one that couldn't be written later each time.
const TRY_AGAIN: Duration = Duration::from_secs(2);
const TRY_AGAIN_AT_MOST: Duration = Duration::from_secs(60);
/// The sidecar's member for the project one was saved from, until it has the
/// copies of extensions that one keeps.
const COPIES_FROM: &str = "copiesFrom";
/// The `extensions.lock` of an open project ([`ProjectFiles::extensions`]).
pub type AskExtensions = dyn Fn(&str, u64, &Document) -> Option<Value> + Send + Sync;
/// How long a quit waits for the last saves' versions. What isn't done by
/// then is made when the project is next opened.
const AT_QUIT: Duration = Duration::from_secs(2);
const EXTENSIONS: &str = "extensions.lock";

/// Keeps the history of a profile's project files. Give it to the kernel as
/// `KernelConfig::project_files`.
pub struct Keeper {
    profile: PathBuf,
    queue: Arc<Queue>,
    extensions: OnceLock<Box<AskExtensions>>,
}
#[derive(Default)]
struct Queue {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}
#[derive(Default)]
struct Waiting {
    files: VecDeque<(ProjectFileSeen, Look)>,
    /// The file each project was last seen in, for [`Keeper::again`].
    last: HashMap<String, ProjectFileSeen>,
    /// What each project just saved as another file was, until it is seen.
    saved_as: HashMap<String, String>,
    /// The projects whose oldest waiting file has to wait longer.
    later: HashMap<String, Later>,
    /// The project whose file is being made into a version.
    busy: Option<String>,
    closed: bool,
}
struct Later {
    at: Instant,
    /// How long it waits when it fails again.
    next: Duration,
    /// Why there is no version, where it isn't only a pull's turn.
    why: Option<Error>,
    /// Keeps the originals the version will name.
    _saving: Option<Saving>,
}
impl Waiting {
    /// The place of the next file whose turn it is, or how long until one's is.
    fn next(&self, now: Instant) -> std::result::Result<usize, Option<Duration>> {
        let wait = |project: &String| {
            let later = self.later.get(project)?;
            (later.at > now).then(|| later.at - now)
        };
        let ready = self.files.iter().position(|(file, _)| wait(&file.project).is_none());
        ready.ok_or_else(|| self.files.iter().filter_map(|(file, _)| wait(&file.project)).min())
    }
    fn why(&self, project: &str) -> Option<Error> {
        self.later.get(project)?.why.clone()
    }
    /// Whether a file of `project` is still to be tried.
    fn on_its_way(&self, project: &str) -> bool {
        self.busy.as_deref() == Some(project)
            || self.why(project).is_none() && self.files.iter().any(|(f, _)| f.project == project)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// Only at bytes no version was read from.
    New,
    /// At the same bytes too: what is said of them changed.
    Again,
    /// At where the place for a project on its way here is. Its bytes are
    /// nobody's, and no version however late the look comes.
    Place,
}
impl Queue {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Keeper {
    pub fn start(profile: &Path) -> Arc<Self> {
        let queue = Arc::new(Queue::default());
        let (jobs, home) = (queue.clone(), profile.to_owned());
        let started = std::thread::Builder::new()
            .name("pm-project-history".into())
            .spawn(move || run(&home, &jobs));
        if let Err(e) = started {
            storage(e);
            queue.waiting().closed = true;
        }
        let home = profile.to_owned();
        let _ = std::thread::Builder::new().name("pm-font-cache".into()).spawn(move || {
            quiet_thread();
            // What went wrong is logged, and the next launch tries again.
            let _ = pm_ext_history::quietly(|| fonts::tidy(&home, fonts::LIMIT, SystemTime::now()));
        });
        Arc::new(Self {
            profile: profile.to_owned(),
            queue,
            extensions: OnceLock::new(),
        })
    }
    pub(crate) fn look(&self, file: &ProjectFileSeen) -> Look {
        let opened = matches!(file.why, Seen::Opened { .. });
        match opened && self.arriving(&file.project, &file.version) {
            true => Look::Place,
            false => Look::New,
        }
    }
    /// Has every save's version say which extensions `ask` found.
    pub fn ask_extensions(&self, ask: Box<AskExtensions>) {
        let _ = self.extensions.set(ask);
    }
    /// Reads the file `project` was last seen in once more, though its bytes
    /// are the newest version's: once shared, a version also names the
    /// originals the project links to. [`Self::settle`] waits for it.
    pub fn again(&self, project: &str) -> Result<()> {
        let mut waiting = self.queue.waiting();
        let file = waiting.last.get(project).cloned().ok_or(Error::Moved)?;
        if waiting.closed {
            return Err(Error::Storage);
        }
        waiting.files.push_back((file, Look::Again));
        self.queue.changed.notify_all();
        Ok(())
    }
    /// Waits until every file seen so far is a version, at most `within`.
    /// Whether they all are. One that couldn't be written is tried once more
    /// now, and then by itself; at the latest when its project is next opened.
    pub fn settle(&self, within: Duration) -> bool {
        let mut waiting = self.queue.waiting();
        let projects: Vec<_> = waiting.files.iter().map(|(file, _)| file.project.clone()).collect();
        self.retry(&mut waiting, &projects);
        let on_its_way = |waiting: &Waiting| {
            waiting.busy.is_some()
                || waiting.files.iter().any(|(file, _)| waiting.on_its_way(&file.project))
        };
        self.wait(waiting, within, on_its_way).files.is_empty()
    }
    /// Whether the file `project` was last seen in is its newest version,
    /// waiting for it at most `within`. False when it still wasn't by then;
    /// the error that keeps it from becoming one, tried once more now.
    pub fn versioned(&self, project: &str, within: Duration) -> Result<bool> {
        let mut waiting = self.queue.waiting();
        self.retry(&mut waiting, &[project.to_owned()]);
        for looked in [false, true] {
            waiting = self.wait(waiting, within, |waiting| waiting.on_its_way(project));
            if let Some(why) = waiting.why(project) {
                return Err(why);
            }
            if waiting.on_its_way(project) {
                return Ok(false);
            }
            let Some(last) = waiting.last.get(project).map(|file| file.version.clone()) else {
                return Ok(true);
            };
            drop(waiting);
            let known = ProjectHistory::open(&self.profile, project)?.sidecar()?.file;
            if known.is_some_and(|file| file.sha256 == last.hash) {
                return Ok(true);
            }
            // Its look is over and the history says another file: once more.
            waiting = self.queue.waiting();
            let newest = waiting.last.get(project).cloned();
            if !looked
                && !waiting.closed
                && !waiting.on_its_way(project)
                && let Some(newest) = newest
            {
                waiting.files.push_back((newest, Look::New));
                self.queue.changed.notify_all();
            }
        }
        Err(Error::Storage)
    }
    /// Why `project`'s last save isn't in its history, while that is being
    /// tried again.
    pub fn trouble(&self, project: &str) -> Option<Error> {
        self.queue.waiting().why(project)
    }
    fn retry(&self, waiting: &mut Waiting, projects: &[String]) {
        for project in projects {
            if let Some(later) = waiting.later.get_mut(project)
                && later.why.take().is_some()
            {
                later.at = Instant::now();
            }
        }
        self.queue.changed.notify_all();
    }
    fn wait<'q>(
        &self,
        mut waiting: MutexGuard<'q, Waiting>,
        within: Duration,
        on_its_way: impl Fn(&Waiting) -> bool,
    ) -> MutexGuard<'q, Waiting> {
        let until = Instant::now() + within;
        while on_its_way(&waiting) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let woken = self.queue.changed.wait_timeout(waiting, left);
            waiting = woken.unwrap_or_else(|e| e.into_inner()).0;
        }
        waiting
    }
}
impl Drop for Keeper {
    /// The kernel lets go of it as the app quits.
    fn drop(&mut self) {
        self.settle(AT_QUIT);
        self.queue.waiting().closed = true;
        self.queue.changed.notify_all();
    }
}
impl Keeper {
    /// What is known of who put what in `from`, in the project made from it.
    fn same_files(&self, from: &str, to: &str) {
        let of = |id| ProjectHistory::open(&self.profile, id);
        // Not noted, the person is asked once more.
        let _ = of(from).and_then(|from| {
            let (known, was_a_file) = (from.brought(), from.head()?.is_some());
            of(to)?.bring(|brought| {
                if was_a_file {
                    brought.made_here = Some(known.made_here == Some(true));
                }
                brought.join(known);
            })
        });
    }
    /// A copy belongs to the workspace of what it was copied from, until it
    /// is moved. Best effort: not noted, it is the first workspace's.
    fn same_workspace(&self, from: &str, to: &str) {
        let of = |id| ProjectHistory::open(&self.profile, id);
        let theirs = of(from).and_then(|history| history.sidecar());
        let Some(workspace) = theirs.ok().and_then(|sidecar| sidecar.workspace) else {
            return;
        };
        let _ = of(to).and_then(|history| {
            history.update_sidecar(|sidecar| {
                sidecar.workspace.get_or_insert(workspace);
            })
        });
    }
}
impl ProjectFiles for Keeper {
    fn attached(&self, library: &LibraryStore) {
        // Not noted, the person is asked about what is theirs.
        let _ = before::note(&self.profile, library);
    }
    fn identify(&self, path: &Path, id: &str) -> String {
        match place(&self.profile, path, id) {
            Ok(Placed::Copy(id)) => id,
            // Unreadable: opened as what it says it is.
            Ok(Placed::Itself) | Err(_) => id.to_owned(),
        }
    }
    fn arriving(&self, project: &str, file: &FileVersion) -> bool {
        let place = |history: ProjectHistory| {
            Ok(history.arriving()? && history.sidecar()?.file.is_some_and(|f| f.sha256 == file.hash))
        };
        ProjectHistory::open(&self.profile, project).and_then(place).unwrap_or(false)
    }
    fn finds(&self, path: &Path, id: &str) -> Finds {
        let project = self.identify(path, id);
        let history = ProjectHistory::open(&self.profile, &project);
        match history.and_then(|history| Ok((history.sidecar()?, history.not_ours()?))) {
            Ok((sidecar, not)) if sidecar.cloud_project.is_some() => Finds::OriginalsBut(not),
            _ => Finds::All,
        }
    }
    fn found(&self, path: &Path, id: &str, what: &[String]) {
        let history = ProjectHistory::open(&self.profile, &self.identify(path, id));
        let _ = history.and_then(|history| {
            history.bring(|brought| brought.found.extend(what.iter().cloned()))
        });
    }
    fn brought(&self, project: &str, sources: &Sources) {
        let history = ProjectHistory::open(&self.profile, project);
        let _ = history.and_then(|history| history.bring(|brought| brought.add(sources)));
    }
    fn copied(&self, from: &str, to: &str, sources: &Sources) {
        let of = |id| ProjectHistory::open(&self.profile, id);
        let _ = of(from).and_then(|from| {
            let to = of(to)?;
            if before::unsaved(&from) {
                return to.bring(|brought| brought.add(sources));
            }
            let known = from.brought();
            if !known.all(sources) {
                before::mixed(&to)?;
            }
            to.bring(|brought| brought.join(known.of(sources)))
        });
    }
    fn new_id(&self) -> String {
        new_project_id()
    }
    fn saved_as(&self, from: &str, to: &str) {
        if from == to {
            return;
        }
        self.same_workspace(from, to);
        self.same_files(from, to);
        // Written down as well: the app may quit before they are copied.
        if let Ok(history) = ProjectHistory::open(&self.profile, to) {
            let _ = history.update_sidecar(|sidecar| {
                sidecar.other.insert(COPIES_FROM.into(), from.into());
            });
        }
        self.queue.waiting().saved_as.insert(to.to_owned(), from.to_owned());
    }
    fn extensions(&self, project: &str, doc_id: u64, document: &Document) -> Option<Value> {
        self.extensions.get()?(project, doc_id, document)
    }
    fn seen(&self, file: ProjectFileSeen) {
        let look = self.look(&file);
        if let Some(from) = &file.copy_of {
            self.same_workspace(from, &file.project);
            // Another file that only says it is that project may name anything.
            let theirs = ProjectHistory::open(&self.profile, from).and_then(|from| from.sidecar());
            let theirs = theirs.ok().and_then(|sidecar| sidecar.file);
            if theirs.is_some_and(|theirs| theirs.sha256 == file.version.hash) {
                self.same_files(from, &file.project);
            }
        }
        if file.why == (Seen::Opened { ours: false }) {
            let history = ProjectHistory::open(&self.profile, &file.project);
            let _ = history.and_then(|history| {
                history.bring(|brought| _ = brought.made_here.get_or_insert(false))
            });
        }
        let mut waiting = self.queue.waiting();
        if waiting.closed {
            return;
        }
        waiting.last.insert(file.project.clone(), file.clone());
        let before = waiting.files.iter_mut().rev().find(|(f, _)| f.project == file.project);
        match before {
            Some((last, Look::New)) if last.why == file.why => *last = file,
            _ => waiting.files.push_back((file, look)),
        }
        self.queue.changed.notify_all();
    }
}

/// The keeper's thread: ends once closed with nothing left to do.
fn quiet_thread() {
    #[cfg(target_os = "macos")]
    // SAFETY: sets only this thread's own scheduling class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}
fn run(profile: &Path, queue: &Queue) {
    quiet_thread();
    loop {
        let mut waiting = queue.waiting();
        let (file, look) = loop {
            let wait = match waiting.next(Instant::now()) {
                Ok(n) => break waiting.files.remove(n).expect("it was just found"),
                Err(wait) => wait,
            };
            // What has to wait longer is made when its project is next opened.
            if waiting.closed {
                return;
            }
            let changed = &queue.changed;
            waiting = match wait {
                Some(wait) => {
                    changed.wait_timeout(waiting, wait).unwrap_or_else(|e| e.into_inner()).0
                }
                None => changed.wait(waiting).unwrap_or_else(|e| e.into_inner()),
            };
        };
        waiting.busy = Some(file.project.clone());
        let from = waiting.saved_as.get(&file.project).cloned();
        drop(waiting);
        let mut saving = None;
        let made = pm_ext_history::quietly(|| {
            let history = ProjectHistory::open(profile, &file.project)?;
            // First, as the open project looks for its extensions meanwhile.
            let noted = history.sidecar()?.other.remove(COPIES_FROM);
            let noted_from = noted.as_ref().and_then(|from| from.as_str());
            if let Some(from) = from.as_deref().or(noted_from).or(file.copy_of.as_deref()) {
                let held = History::new(profile).lock()?;
                Registry::change(profile, &held, |r| r.project_copied(from, &file.project))?;
                if noted.is_some() {
                    history.update_sidecar(|sidecar| _ = sidecar.other.remove(COPIES_FROM))?;
                }
            }
            saving = history.pending_media().saving()?;
            record(profile, &file, look)
        });
        let mut waiting = queue.waiting();
        waiting.busy = None;
        let last = waiting.later.remove(&file.project);
        let why = match made.unwrap_or(Err(Error::Storage)) {
            // The pull's own save, or one made meanwhile: its version comes
            // after the pull's.
            Err(Error::PullUnfinished) => Some(None),
            // Nothing trying again would change: it has no history, or its
            // first version is on its way here.
            Ok(_) | Err(Error::BadId | Error::Arriving | Error::Moved) => None,
            Err(why) => Some(Some(why)),
        };
        match why {
            Some(why) => {
                let next = last.filter(|_| why.is_some()).map_or(TRY_AGAIN, |last| last.next);
                let later = Later {
                    at: Instant::now() + next,
                    next: (next * 2).min(TRY_AGAIN_AT_MOST),
                    why,
                    _saving: saving,
                };
                waiting.later.insert(file.project.clone(), later);
                waiting.files.push_front((file, look));
            }
            None => _ = waiting.saved_as.remove(&file.project),
        }
        queue.changed.notify_all();
    }
}

/// Makes the file a version of its project, unless it is one already.
pub(crate) fn record(profile: &Path, seen: &ProjectFileSeen, look: Look) -> Result<Committed> {
    if !usable_id(&seen.project) {
        return Err(Error::BadId);
    }
    let history = ProjectHistory::open(profile, &seen.project)?;
    let version = &seen.version;
    let file = SavedFile {
        path: version.path.clone(),
        sha256: version.hash.clone(),
        device: version.stat.dev,
        inode: version.stat.ino,
    };
    let (known, head) = (history.sidecar()?, history.head()?);
    if look == Look::Place && head.is_some() {
        return Err(Error::Arriving);
    }
    if (known.file.as_ref() != Some(&file) || known.copy_of != seen.copy_of) && head.is_some() {
        // Noted before the version is made only where the bytes are the same.
        let same = known.file.as_ref().is_some_and(|f| f.sha256 == file.sha256);
        history.update_sidecar(|s| {
            s.copy_of.clone_from(&seen.copy_of);
            if same {
                s.file = Some(file.clone());
            }
        })?;
    }
    if head.is_none() && known.cloud_project.is_some() {
        // What it is comes with the pull. The place for it may have moved;
        // a file the pull wrote is noted by the pull.
        history.update_sidecar(|s| match &mut s.file {
            Some(noted) if noted.sha256 == file.sha256 => *noted = file,
            _ => {}
        })?;
        return Err(Error::Arriving);
    }
    let only = head.is_none() || known.file.as_ref().is_some_and(|f| f.sha256 == file.sha256);
    if only && known.cloud_project.is_none() && before::had(&history, seen, head.is_some()) {
        let named = named(&history, seen)?;
        history.bring(|brought| {
            brought.add(&named);
            brought.found.clear();
            brought.made_here = Some(true);
        })?;
    }
    let mut locks = Files::new();
    for lock in shared_tree::LOCKS {
        if let Some(head) = head
            && let Some(list) = history.file(head, lock)?
        {
            locks.insert(lock.into(), list);
        }
    }
    // What nobody could say is what the newest version, or a pull, said.
    // A shared project's list of extensions is its push's to write: every
    // version's is read there, and a person is asked before it names what the
    // others don't have.
    let mut changed = false;
    if let Some(found) = &seen.locks.extensions
        && known.cloud_project.is_none()
    {
        changed |= put_lock(&mut locks, EXTENSIONS, found);
    }
    if let Some(found) = &seen.locks.fonts {
        changed |= put_lock(&mut locks, fonts::LOCK, &fonts::shared(&history, found)?);
    }
    // The file says neither which extensions it uses nor all of its fonts, so
    // the same bytes are a version of their own when those changed.
    if look == Look::New
        && !changed
        && let Some(head) = head
        && known.file.as_ref().is_some_and(|f| f.sha256 == file.sha256)
    {
        return Ok(Committed::Already(head));
    }
    let (mut files, local, said) = read(&history, seen, head, &mut locks)?;
    files.extend(locks);
    history.remember_local(&local)?;
    let me = known.me.as_deref();
    let (author, message) = match &seen.why {
        Seen::Saved { by } => (author(*by, me), SAVED),
        Seen::Restored { by, label } => (author(*by, me), label.as_str()),
        Seen::Opened { ours: false } if head.is_some() => (Author::app(), SAVED_OUTSIDE),
        // Before this history was kept, or a save this thread never got to.
        Seen::Opened { .. } => (Author::person(me), SAVED),
    };
    let made = match history.make(head, files, &author, message, Some(file), Some(said), look == Look::Again) {
        // A pull or a push made one since `head` was read: what that one says
        // and the file can't is kept, by reading both again.
        Err(Error::Moved) => return record(profile, seen, look),
        made => made?,
    };
    if head.is_none() && seen.copy_of.is_some() {
        history.update_sidecar(|s| s.copy_of.clone_from(&seen.copy_of))?;
    }
    if head.is_none() && matches!(seen.why, Seen::Saved { .. }) {
        history.bring(|brought| _ = brought.made_here.get_or_insert(true))?;
    }
    Ok(made)
}
/// Puts what was `found` in `locks` as the file `lock`. Whether that is news;
/// a project that never used an extension, or a font, has no such file.
pub(crate) fn put_lock(locks: &mut Files, lock: &str, found: &Value) -> bool {
    let all = found.get(lock.trim_end_matches(".lock")).and_then(Value::as_object);
    if all.is_none_or(|all| all.is_empty()) && !locks.contains_key(lock) {
        return false;
    }
    let list = (pm_model::json::to_canonical_string(found) + "\n").into_bytes();
    let before = locks.insert(lock.into(), list);
    before.as_ref() != locks.get(lock)
}
/// What follows the person's name in their agent's.
pub(crate) const S_AGENT: &str = "’s agent";
/// An agent here, while nobody knows the person by a name.
pub(crate) const AN_AGENT: &str = "Agent via Powermove";
/// `me`: who the others know the person here as, once the project is shared.
fn author(by: Origin, me: Option<&str>) -> Author {
    match (by, me) {
        (Origin::Interface | Origin::Extension, me) => Author::person(me),
        (Origin::Agent | Origin::Mcp, None) => Author::agent("Agent"),
        (Origin::Agent | Origin::Mcp, Some(me)) => {
            Author { name: format!("{me}{S_AGENT}"), ..Author::agent("Agent") }
        }
    }
}

/// The shared files of the project `seen` holds, and what stays on this Mac:
/// for all of its versions, and of this one.
/// Originals a shared project links to are kept until the cloud has them.
/// `locks` gets the fonts the file names, where no save said.
fn read(
    history: &ProjectHistory,
    seen: &ProjectFileSeen,
    head: Option<ObjectId>,
    locks: &mut Files,
) -> Result<(Files, Value, Said)> {
    let file = held(seen)?;
    let mut read = opened(&file)?;
    let mut document = std::mem::take(&mut read.document);
    let carried = document.get(pm_kernel::project_fonts::MEMBER);
    // No older version of the app knows a font's record, so the container
    // lists it apart.
    let records: Vec<_> = read.media.iter().chain(&read.archived_media).collect();
    let found = seen.locks.fonts.as_ref();
    fonts::of_file(history, locks, found, carried, &file, &records)?;
    let project = in_document(&mut document);
    asset_order::adopt(project, std::mem::take(&mut read.asset_order));
    let Some(members) = project.as_object_mut() else {
        return Err(storage("the file holds no project"));
    };
    members.insert("id", Value::from(seen.project.as_str()));
    let said = history.says(project)?;

    let mut facts = Facts::default();
    for item in &read.media {
        if let (Some(id), Some(sha256)) = (item.id.as_str(), &item.sha256)
            && !is_sequence(project, id)
        {
            let media = Media::Bytes {
                sha256: sha256.clone(),
                length: item.length,
            };
            facts.assets.insert(id.to_owned(), media);
        }
    }
    // Once the file has it, it is theirs also when a later one leaves it out.
    let brought = history.brought();
    let mut theirs: BTreeSet<_> = (read.media.iter().chain(&read.archived_media))
        .filter_map(|item| Some((item.id.as_str(), item.sha256.as_ref()?)))
        .filter(|(id, sha256)| brought.embedded(*id, sha256))
        .map(|(_, sha256)| sha256.clone())
        .collect();
    let kept = history.sidecar()?;
    let shared = kept.cloud_project.is_some();
    if shared {
        let said = said_of_comments(history, project, head)?;
        facts.comment_files = shared_tree::comment_files(project, &said);
        facts.comment_names = shared_tree::comment_names(project, &said);
        // What no version has was written here, and so was all of it before
        // anyone else had the project.
        if let Some(me) = &kept.me {
            let alone = history.cloud_head()?.is_none();
            let there: BTreeSet<_> = said.values().flat_map(|thread| shared_tree::message_ids(thread)).collect();
            for id in comments(project).flat_map(shared_tree::unsigned).filter(|id| alone || !there.contains(*id)) {
                facts.comment_names.entry(id.to_owned()).or_insert_with(|| me.clone());
            }
        }
        if let Some(head) = head {
            let project = history.file(head, shared_tree::PROJECT)?;
            facts.id = project.and_then(|project| shared_tree::id(&project));
        }
        theirs.extend(keep_linked(history, project, &seen.version.path, &mut facts));
        let sequences = sequences(history, project, &seen.version.path, embedded(&file, &read));
        theirs.extend(keep_sequences(history, sequences, &mut facts));
        theirs.extend(keep_attached(history, project, &mut facts));
        crate::small::name(history, project, &mut facts);
    }
    own(history, theirs)?;
    let mut split = shared_tree::split_with(project, &facts).map_err(storage)?;
    if let Some(head) = head
        && known_before(history, head, &split.files, &mut facts)?
    {
        split = shared_tree::split_with(project, &facts).map_err(storage)?;
    }
    if shared {
        let embedded = read.media.iter().filter_map(|m| m.sha256.as_deref());
        keep_left_out(history, &embedded.collect())?;
    }
    Ok((split.files, split.local, said))
}
/// The very file that was seen.
fn held(seen: &ProjectFileSeen) -> Result<std::fs::File> {
    if let Some(file) = seen.version.reader() {
        return Ok(file?);
    }
    // Not held: it must still be the one there.
    let file = std::fs::File::open(&seen.version.path)?;
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    match (meta.dev(), meta.ino()) == (seen.version.stat.dev, seen.version.stat.ino) {
        true => Ok(file),
        false => Err(Error::Moved),
    }
}
/// Every file the project `seen` holds names, wherever it is now.
fn named(history: &ProjectHistory, seen: &ProjectFileSeen) -> Result<Sources> {
    let (file, path) = (held(seen)?, &seen.version.path);
    let mut read = opened(&file)?;
    let mut document = std::mem::take(&mut read.document);
    let project: &Value = in_document(&mut document);
    let mut out = Sources::default();
    let assets = project.get("assets").and_then(Value::as_object);
    out.links.extend(assets.into_iter().flat_map(|a| a.iter()).filter_map(|(_, a)| source(a, path)));
    out.links.extend(attached(project).map(|(_, path)| path));
    let inside = read.media.iter().chain(&read.archived_media);
    out.originals.extend(inside.filter_map(|item| item.sha256.clone()));
    let kept = project.get("nativeMediaVersions").and_then(|v| v.get("originals")?.as_object());
    for original in kept.into_iter().flat_map(|all| all.iter()).map(|(_, original)| original) {
        let text = |key: &str| original.get(key).and_then(Value::as_str);
        if let Some(sha256) = text("sha256") {
            out.originals.push(sha256.to_owned());
            if text("mime") == Some(shared_tree::SEQUENCE_MIME) {
                out.sequences.push(sha256.to_owned());
            }
        }
    }
    let in_place = sequences(history, project, path, embedded(&file, &read));
    out.sequences.extend(in_place.iter().map(|one| brought::hash(&one.says)));
    Ok(out)
}
/// What the project file `file` holds. The bytes were checked when they were
/// written or opened; media isn't read here.
fn opened(file: &std::fs::File) -> Result<container::Container> {
    let options = container::ReadOptions {
        verify_media: false,
    };
    container::read_container(file, options).map_err(storage)
}
fn in_document(document: &mut Value) -> &mut Value {
    match document.get("proj").is_some_and(Value::is_truthy) {
        true => document.as_object_mut().and_then(|all| all.get_mut("proj")).expect("just seen"),
        false => document,
    }
}
/// The bytes of the small original `file` has under an id.
fn embedded<'a>(
    file: &'a std::fs::File,
    read: &'a container::Container,
) -> impl Fn(&str) -> Option<Vec<u8>> + 'a {
    use std::os::unix::fs::FileExt;
    move |version| {
        let item = read.media.iter().find(|item| item.id.as_str() == Some(version))?;
        let mut bytes = vec![0; usize::try_from(item.length).ok().filter(|n| *n <= SMALL)?];
        file.read_exact_at(&mut bytes, item.offset).ok()?;
        Some(bytes)
    }
}
/// Adds what `head` says about the bytes of assets that are still what they
/// were and `files` doesn't: an original that isn't on this Mac, and the small
/// copy the cloud made. Whether there was any.
fn known_before(
    history: &ProjectHistory,
    head: ObjectId,
    files: &Files,
    facts: &mut Facts,
) -> Result<bool> {
    let asset = |bytes: &[u8]| {
        let file = pm_model::json::parse_bytes(bytes).ok()?;
        file.get("value").map(shared_tree::descriptor)
    };
    let mut before = Files::new();
    for (path, now) in files.iter().filter(|(path, _)| path.starts_with("assets/")) {
        if let Some(was) = history.file(head, path)?
            && was != *now
            && let (Some(a), Some(b)) = (asset(&was), asset(now))
            && a.identical(&b)
        {
            before.insert(path.clone(), was);
        }
    }
    let now = shared_tree::media(files).map_err(storage)?;
    let mut proxies = shared_tree::proxies(&before).map_err(storage)?;
    let mut found = false;
    for (id, was) in shared_tree::media(&before).map_err(storage)? {
        if now.get(&id).is_some_and(|now| *now != was) {
            continue;
        }
        if let Some(proxy) = proxies.remove(&id) {
            facts.proxies.insert(id.clone(), proxy);
            found = true;
        }
        found |= !now.contains_key(&id);
        facts.assets.entry(id).or_insert(was);
    }
    Ok(found)
}
fn is_sequence(project: &Value, asset: &str) -> bool {
    let asset = project.get("assets").and_then(|a| a.get(asset));
    asset.is_some_and(|a| a.get("imageSequence").is_some())
}
/// The files on this Mac's disks the assets of `project` link to, but for
/// those `has`.
fn links<'p>(
    project: &'p Value,
    file: &Path,
    has: impl Fn(&str) -> bool,
) -> Vec<(&'p str, &'p Value, PathBuf)> {
    let assets = project.get("assets").and_then(Value::as_object);
    (assets.into_iter().flat_map(|a| a.iter()))
        .filter_map(|(id, asset)| Some((id.as_str()?, asset)))
        .filter(|(id, asset)| !has(id) && asset.get("imageSequence").is_none())
        .filter_map(|(id, asset)| Some((id, asset, linked(asset, file)?)))
        .filter(|(_, _, source)| !in_the_cloud_only(source))
        .collect()
}
/// Keeps every linked original of theirs the project names whose bytes aren't
/// in its file. One that can't be kept (moved, on a disk that is away) is
/// named without its bytes, which is what a push then reports. Returns the
/// hashes of those kept.
fn keep_linked(
    history: &ProjectHistory,
    project: &Value,
    file: &Path,
    facts: &mut Facts,
) -> Vec<String> {
    let (brought, mut kept) = (history.brought(), vec![]);
    for (id, _, source) in links(project, file, |id| facts.assets.contains_key(id)) {
        if brought.link(history.profile(), &source)
            && let Ok(Some(pinned)) = history.pending_media().pin_new(&[source])
            && let Some((sha256, length)) = pinned.into_iter().next()
        {
            kept.push(sha256.clone());
            let media = Media::Bytes { sha256, length };
            facts.assets.insert(id.to_owned(), media);
        }
    }
    kept
}
/// The files kept with the comments of `project` that it doesn't say the bytes
/// of: those written on this Mac, and any an agent or a file brought in. What
/// each is called, and where it is.
fn attached(project: &Value) -> impl Iterator<Item = (&str, PathBuf)> {
    let files = comments(project).filter_map(|thread| thread.get("files")?.as_array()).flatten();
    files.filter(|file| file.get("sha256").is_none()).filter_map(|file| {
        let path = PathBuf::from(file.get("path")?.as_str()?);
        path.is_absolute().then_some((file.get("name")?.as_str()?, path))
    })
}
fn comments(project: &Value) -> impl Iterator<Item = &Value> {
    project.get("comments").and_then(Value::as_array).into_iter().flatten()
}
/// What the version `head` says of the comments `project` has.
fn said_of_comments(history: &ProjectHistory, project: &Value, head: Option<ObjectId>) -> Result<Files> {
    let mut said = Files::new();
    for id in comments(project).filter_map(|thread| thread.get("id")?.as_js_string()) {
        let path = shared_tree::comment_path(id);
        if let Some(head) = head
            && let Some(bytes) = history.file(head, &path)?
        {
            said.insert(path, bytes);
        }
    }
    Ok(said)
}
/// Keeps those of theirs no version has named yet, as [`keep_linked`] does.
fn keep_attached(history: &ProjectHistory, project: &Value, facts: &mut Facts) -> Vec<String> {
    let (brought, mut kept) = (history.brought(), vec![]);
    for (_, source) in attached(project) {
        let Some(path) = source.to_str().filter(|path| !facts.comment_files.contains_key(*path)) else {
            continue;
        };
        if brought.link(history.profile(), &source)
            && source.is_file()
            && !in_the_cloud_only(&source)
            && let Ok(Some(pinned)) = history.pending_media().pin_new(std::slice::from_ref(&source))
            && let Some((sha256, length)) = pinned.into_iter().next()
        {
            kept.push(sha256.clone());
            facts.comment_files.insert(path.to_owned(), (sha256, length));
        }
    }
    kept
}
/// The most a file that names a sequence's folder may be.
const SMALL: usize = 64 << 10;
/// An image sequence the project reads in place, whose original is only a
/// small file that says where.
struct InPlace<'p> {
    id: &'p str,
    asset: &'p Value,
    /// That file.
    says: Vec<u8>,
    sequence: Sequence,
    frames: BTreeMap<i64, PathBuf>,
}
/// Those with a frame here, but for ones a cloud drive has yet to download.
fn sequences<'p>(
    history: &ProjectHistory,
    project: &'p Value,
    file: &Path,
    embedded: impl Fn(&str) -> Option<Vec<u8>>,
) -> Vec<InPlace<'p>> {
    let mut out = vec![];
    let retained = |version: &str| {
        let sha256 = original(project, version)?.get("sha256")?.as_str()?;
        std::fs::read(history.profile().join("media/retained").join(sha256)).ok()
    };
    let assets = project.get("assets").and_then(Value::as_object);
    for (id, asset) in assets.into_iter().flat_map(|a| a.iter()) {
        let (Some(id), Some(_)) = (id.as_str(), asset.get("imageSequence")) else {
            continue;
        };
        let bytes = match shared_tree::version_of(project, id) {
            Some(version) => embedded(version).or_else(|| retained(version)),
            None => linked(asset, file)
                .filter(|path| path.metadata().is_ok_and(|m| m.len() <= SMALL as u64))
                .and_then(|path| std::fs::read(path).ok()),
        };
        let Some(says) = bytes else { continue };
        let Some((folder, sequence)) = Sequence::from_local(&says) else {
            continue;
        };
        let frames = frames(Path::new(&folder), &sequence);
        if !frames.is_empty() && !frames.values().any(|path| in_the_cloud_only(path)) {
            out.push(InPlace { id, asset, says, sequence, frames });
        }
    }
    out
}
/// Keeps every frame of the sequences that are theirs. One with a frame that
/// can't be kept is named without its bytes, as other media is. Returns the
/// hashes of what was kept.
fn keep_sequences(
    history: &ProjectHistory,
    all: Vec<InPlace<'_>>,
    facts: &mut Facts,
) -> Vec<String> {
    let (brought, mut kept) = (history.brought(), vec![]);
    for InPlace { id, says, mut sequence, frames, .. } in all {
        if !brought.sequence(&says) {
            continue;
        }
        let (numbers, paths): (Vec<_>, Vec<_>) = frames.into_iter().unzip();
        if let Ok(Some(pinned)) = history.pending_media().pin_new(&paths) {
            kept.extend(pinned.iter().map(|(sha256, _)| sha256.clone()));
            sequence.frames = (numbers.into_iter().zip(pinned))
                .map(|(number, (sha256, length))| (number, sha256, length))
                .collect();
            facts.assets.insert(id.to_owned(), Media::Sequence(sequence));
        }
    }
    kept
}
fn original<'a>(project: &'a Value, version: &str) -> Option<&'a Value> {
    project.get("nativeMediaVersions")?.get("originals")?.get(version)
}
/// The files of `sequence` in `folder`, by number: one listing, whatever the
/// numbers span.
fn frames(folder: &Path, sequence: &Sequence) -> BTreeMap<i64, PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let digits = name.strip_prefix(&sequence.prefix)?.strip_suffix(&sequence.suffix)?;
            let number: i64 = digits.parse().ok()?;
            let one = (sequence.first..=sequence.last).contains(&number)
                && sequence.file_name(number) == name
                && file.path().is_file();
            one.then(|| (number, file.path()))
        })
        .collect()
}
/// What was kept of theirs, and what they put in the file, is theirs to share
/// whoever named it before.
fn own(history: &ProjectHistory, own: BTreeSet<String>) -> Result<()> {
    if !own.is_subset(&history.brought().files) {
        history.bring(|brought| brought.files.extend(own.iter().cloned()))?;
    }
    if !history.not_ours()?.is_disjoint(&own) {
        history.change_not_ours(&BTreeSet::new(), &own)?;
    }
    Ok(())
}
/// What the project's file names on this Mac that nobody put in it here, and
/// nobody said to leave out: linked files, those kept with comments, and the
/// folders of sequences.
pub(crate) fn unasked(history: &ProjectHistory) -> Result<Vec<Unasked>> {
    let Some(saved) = history.sidecar()?.file else {
        return Ok(vec![]);
    };
    let file = std::fs::File::open(&saved.path)?;
    let mut read = opened(&file)?;
    let mut document = std::mem::take(&mut read.document);
    let project: &Value = in_document(&mut document);
    let (brought, not) = (history.brought(), history.not_ours()?);
    let profile = history.profile();
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let size = |path: &Path| path.metadata().map_or(0, |meta| meta.len());
    let name = |id: &str, asset: &Value| {
        asset.get("name").and_then(Value::as_str).unwrap_or(id).to_owned()
    };
    let inside = |id: &str| read.media.iter().any(|item| item.id.as_str() == Some(id));
    let linked = links(project, &saved.path, inside).into_iter();
    let attached = attached(project).filter(|(_, path)| path.is_file() && !in_the_cloud_only(path));
    let mut out: Vec<_> = (linked.map(|(id, asset, source)| (name(id, asset), source)))
        .chain(attached.map(|(name, path)| (name.to_owned(), path)))
        .filter(|(_, source)| {
            // Someone else's that didn't come: this Mac's own is another matter.
            let named = brought::own_copy(profile, source).is_some_and(|sha256| not.contains(sha256));
            !named && !brought.link(profile, source)
        })
        .map(|(name, source)| Unasked {
            name,
            path: real(&source),
            size: size(&source),
            at: At::Link(source),
        })
        .collect();
    for one in sequences(history, project, &saved.path, embedded(&file, &read)) {
        if !brought.sequence(&one.says)
            && let Some(first) = one.frames.values().next()
        {
            out.push(Unasked {
                name: name(one.id, one.asset),
                path: real(first),
                size: one.frames.values().map(|path| size(path)).sum(),
                at: At::Sequence(brought::hash(&one.says)),
            });
        }
    }
    out.retain(|file| !brought.left.contains(&file.at.key()));
    Ok(out)
}
/// Media of theirs an earlier unsent version names that this save left out of
/// the file: the app keeps what it imported, which is where it is taken from.
fn keep_left_out(
    history: &ProjectHistory,
    embedded: &std::collections::HashSet<&str>,
) -> Result<()> {
    let (pending, not, brought) = (history.pending_media(), history.not_ours()?, history.brought());
    for sha256 in pending.unsent()? {
        let kept = history.profile().join("media/retained").join(&sha256);
        if brought.files.contains(&sha256)
            && !not.contains(&sha256)
            && !embedded.contains(sha256.as_str())
            && pending.path(&sha256).is_none() && kept.is_file()
        {
            match pending.pin(&sha256, &kept) {
                // Not that file any more: named without its bytes, as others are.
                Ok(_) | Err(Error::MediaChanged) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}
/// The file an asset links to.
pub(crate) fn linked(asset: &Value, project_file: &Path) -> Option<PathBuf> {
    source(asset, project_file).filter(|path| path.is_file())
}
/// Where it says that is, whether it is there or not.
fn source(asset: &Value, project_file: &Path) -> Option<PathBuf> {
    let path = asset.get("sourcePath").or_else(|| asset.get("path"))?;
    Some(project_file.parent()?.join(path.as_str()?))
}
/// Reading a file its cloud drive hasn't downloaded would download it.
fn in_the_cloud_only(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        std::fs::metadata(path).is_ok_and(|m| m.st_flags() & SF_DATALESS != 0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}
