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
use crate::{
    Author, Committed, Error, Files, ObjectId, Placed, ProjectHistory, Result, SAVED,
    SAVED_OUTSIDE, SavedFile, new_project_id, place, storage, usable_id,
};
use pm_kernel::Origin;
use pm_kernel::project_files::{ProjectFileSeen, ProjectFiles, Seen};
use pm_model::shared_tree::{self, Facts, Media};
use pm_model::{Value, asset_order, container};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// How often a save made while a pull is being finished is tried again.
const WAIT_FOR_PULL: Duration = Duration::from_secs(2);
/// How long a quit waits for the last saves' versions. What isn't done by
/// then is made when the project is next opened.
const AT_QUIT: Duration = Duration::from_secs(2);

/// Keeps the history of a profile's project files. Give it to the kernel as
/// `KernelConfig::project_files`.
pub struct Keeper {
    profile: PathBuf,
    queue: Arc<Queue>,
}
#[derive(Default)]
struct Queue {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}
#[derive(Default)]
struct Waiting {
    files: VecDeque<ProjectFileSeen>,
    /// One is being made into a version.
    busy: bool,
    closed: bool,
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
        Arc::new(Self {
            profile: profile.to_owned(),
            queue,
        })
    }
    /// Waits until every file seen so far is a version, at most `within`.
    /// Whether they all are: one that isn't becomes a version when its
    /// project is next opened.
    pub fn settle(&self, within: Duration) -> bool {
        let until = Instant::now() + within;
        let mut waiting = self.queue.waiting();
        while waiting.busy || !waiting.files.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let woken = self.queue.changed.wait_timeout(waiting, left);
            waiting = woken.unwrap_or_else(|e| e.into_inner()).0;
        }
        true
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
impl ProjectFiles for Keeper {
    fn identify(&self, path: &Path, id: &str) -> String {
        match place(&self.profile, path, id) {
            Ok(Placed::Copy(id)) => id,
            // Unreadable: opened as what it says it is.
            Ok(Placed::Itself) | Err(_) => id.to_owned(),
        }
    }
    fn new_id(&self) -> String {
        new_project_id()
    }
    fn seen(&self, file: ProjectFileSeen) {
        let mut waiting = self.queue.waiting();
        if waiting.closed {
            return;
        }
        match waiting.files.back_mut() {
            Some(last) if last.project == file.project && last.why == file.why => *last = file,
            _ => waiting.files.push_back(file),
        }
        self.queue.changed.notify_all();
    }
}

/// The keeper's thread: ends once closed with nothing left to do.
fn run(profile: &Path, queue: &Queue) {
    #[cfg(target_os = "macos")]
    // SAFETY: sets only this thread's own scheduling class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    loop {
        let mut waiting = queue.waiting();
        let file = loop {
            if let Some(file) = waiting.files.pop_front() {
                break file;
            }
            if waiting.closed {
                return;
            }
            waiting = queue
                .changed
                .wait(waiting)
                .unwrap_or_else(|e| e.into_inner());
        };
        waiting.busy = true;
        drop(waiting);
        let made = pm_ext_history::quietly(|| record(profile, &file));
        let mut waiting = queue.waiting();
        waiting.busy = false;
        // The pull's own save, or one made meanwhile: its version comes after
        // the pull's. Closing, the next open makes it instead.
        if matches!(made, Some(Err(Error::PullUnfinished))) && !waiting.closed {
            waiting.files.push_front(file);
            let woken = queue.changed.wait_timeout(waiting, WAIT_FOR_PULL);
            drop(woken.unwrap_or_else(|e| e.into_inner()));
        }
        queue.changed.notify_all();
    }
}

/// Makes the file a version of its project, unless it is one already.
pub(crate) fn record(profile: &Path, seen: &ProjectFileSeen) -> Result<Committed> {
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
    if let Some(head) = head
        && known.file.as_ref().is_some_and(|f| f.sha256 == file.sha256)
    {
        return Ok(Committed::Already(head));
    }
    let (mut files, local) = read(&history, seen, head)?;
    // Who writes the lists of extensions and fonts replaces them; a save by
    // itself keeps what the newest version, or a pull, said.
    for lock in shared_tree::LOCKS {
        if let Some(head) = head
            && let Some(list) = history.file(head, lock)?
        {
            files.insert(lock.into(), list);
        }
    }
    history.remember_local(&local)?;
    let (author, message) = match &seen.why {
        Seen::Saved { by } => (author(*by), SAVED),
        Seen::Restored { by, label } => (author(*by), label.as_str()),
        Seen::Opened { ours: false } if head.is_some() => (Author::app(), SAVED_OUTSIDE),
        // Before this history was kept, or a save this thread never got to.
        Seen::Opened { .. } => (Author::person(None), SAVED),
    };
    let made = history.commit(files, &author, message, Some(file))?;
    if head.is_none() && seen.copy_of.is_some() {
        history.update_sidecar(|s| s.copy_of.clone_from(&seen.copy_of))?;
    }
    Ok(made)
}
fn author(by: Origin) -> Author {
    match by {
        Origin::Agent | Origin::Mcp => Author::agent("Agent"),
        Origin::Interface | Origin::Extension => Author::person(None),
    }
}

/// The shared files of the project `seen` holds, and what stays on this Mac.
/// Originals a shared project links to are kept until the cloud has them.
fn read(
    history: &ProjectHistory,
    seen: &ProjectFileSeen,
    head: Option<ObjectId>,
) -> Result<(Files, Value)> {
    let file = match seen.version.reader() {
        Some(file) => file?,
        // Not held: the file must still be the one that was seen.
        None => {
            let file = std::fs::File::open(&seen.version.path)?;
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata()?;
            if (meta.dev(), meta.ino()) != (seen.version.stat.dev, seen.version.stat.ino) {
                return Err(Error::Moved);
            }
            file
        }
    };
    // The bytes were checked when they were written or opened; media isn't
    // read here.
    let options = container::ReadOptions {
        verify_media: false,
    };
    let read = container::read_container(&file, options).map_err(storage)?;
    let mut document = read.document;
    let whole = document.get("proj").is_some_and(Value::is_truthy);
    let project = match document.as_object_mut() {
        Some(members) if whole => members.get_mut("proj").unwrap(),
        _ => &mut document,
    };
    asset_order::adopt(project, read.asset_order);
    let Some(members) = project.as_object_mut() else {
        return Err(storage("the file holds no project"));
    };
    members.insert("id", Value::from(seen.project.as_str()));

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
    let shared = history.sidecar()?.cloud_project.is_some();
    if shared {
        keep_linked(history, project, &seen.version.path, &mut facts);
    }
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
    Ok((split.files, split.local))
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
/// Keeps every linked original the project names whose bytes aren't in its
/// file. One that can't be kept (moved, on a disk that is away) is named
/// without its bytes, which is what a push then reports.
fn keep_linked(history: &ProjectHistory, project: &Value, file: &Path, facts: &mut Facts) {
    let assets = project.get("assets").and_then(Value::as_object);
    for (id, asset) in assets.into_iter().flat_map(|a| a.iter()) {
        let Some(id) = id.as_str() else { continue };
        if facts.assets.contains_key(id) || asset.get("imageSequence").is_some() {
            continue;
        }
        if let Some(source) = linked(asset, file)
            && !in_the_cloud_only(&source)
            && let Ok(Some((sha256, length))) = history.pending_media().pin_new(&source)
        {
            let media = Media::Bytes { sha256, length };
            facts.assets.insert(id.to_owned(), media);
        }
    }
}
/// Media an earlier unsent version names that this save left out of the
/// file: the app keeps what it imported, which is where it is taken from.
fn keep_left_out(
    history: &ProjectHistory,
    embedded: &std::collections::HashSet<&str>,
) -> Result<()> {
    let Some(profile) = history.dir().ancestors().nth(2) else {
        return Ok(());
    };
    let pending = history.pending_media();
    for sha256 in pending.unsent()? {
        let kept = profile.join("media/retained").join(&sha256);
        if !embedded.contains(sha256.as_str()) && pending.path(&sha256).is_none() && kept.is_file()
        {
            pending.pin(&sha256, &kept)?;
        }
    }
    Ok(())
}
/// The file an asset links to.
pub(crate) fn linked(asset: &Value, project_file: &Path) -> Option<PathBuf> {
    let path = asset.get("sourcePath").or_else(|| asset.get("path"))?;
    let path = project_file.parent()?.join(path.as_str()?);
    path.is_file().then_some(path)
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
