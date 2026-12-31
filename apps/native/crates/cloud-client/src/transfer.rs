//! Sending and fetching a project's files: several at once, each hashed as it
//! is read, never whole in memory. What was cut short by a quit goes on from
//! where it was: the cloud knows the parts it has of an upload, and a
//! download keeps the stretches it got beside the file.
use crate::{
    Cloud, Error, FileError, Moved, Problem, Result,
    api::Objects,
    wire::{
        Sha1, Sha256, Uuid,
        sync::{
            self, DOWNLOADS, Download, FRAMES, Finish, INFLATED_BYTES, LARGE_OBJECT_BYTES,
            MEDIA_BYTES, MISSING, Missing, OBJECT_BYTES, REQUEST_BYTES, Upload, UploadOf,
            WANTS,
        },
    },
};
use pm_ext_history::{ObjectId, repo::loose_size};
use pm_services::surfaces::publish_tree;
use sha2::Digest as _;
use std::{
    any::Any,
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::{Read, Seek as _, SeekFrom, Write as _},
    os::unix::fs::{FileExt as _, MetadataExt as _},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Requests at once; one, with rests between, while the person plays or
/// exports. Small ones wait more than they carry, so there are many; a large
/// one takes the place of several.
const AT_ONCE: usize = 12;
const LARGE: usize = AT_ONCE / 3;
/// What a small one carries at most, unless a single thing is larger.
const PIECE: usize = 48;
const PIECE_BYTES: u64 = 2 << 20;
/// How many objects go in one: each is tiny, and each request costs the cloud
/// a turn at its workspace's storage.
const OBJECT_PIECE: usize = 128;
/// What one download request asks for.
const STRETCH: u64 = 8 << 20;

/// What an operation is doing, for its sheet and the titlebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Preparing,
    /// Making small copies of footage.
    Copying,
    Sending,
    Fetching,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileProgress {
    pub sha256: Sha256,
    pub name: String,
    pub size: u64,
    pub done: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// The project's files, in the order they were asked for.
    pub files: Vec<FileProgress>,
    pub paused: bool,
    /// The cloud couldn't be reached and is asked again in a moment.
    pub unreached: bool,
    /// What a pull brought, once the open project has it: its file is still
    /// being saved.
    pub took: Option<Took>,
}
/// The versions a pull went from and to, and what it is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Took {
    pub went: (ObjectId, ObjectId),
    pub label: String,
}
impl Progress {
    pub fn done(&self) -> u64 {
        self.files.iter().map(|f| f.done).sum()
    }
    pub fn total(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

#[derive(Default)]
struct State {
    cancelled: bool,
    progress: Progress,
}
/// One push or pull as the person sees it: how far it is, and pausing and
/// stopping it. Clones are the same one.
#[derive(Clone, Default)]
pub struct Transfer {
    state: Arc<(Mutex<State>, Condvar)>,
    busy: Arc<AtomicBool>,
    brief: bool,
}
impl std::fmt::Debug for Transfer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Transfer")
    }
}
impl Transfer {
    /// `busy`: whether the person plays or exports, as the app says while it
    /// goes on.
    pub fn new(busy: Arc<AtomicBool>) -> Self {
        Self {
            busy,
            ..Default::default()
        }
    }
    /// For what nobody waits for and is done again anyway: it says soon that
    /// the cloud can't be reached.
    pub fn brief(self) -> Self {
        Self { brief: true, ..self }
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.state.1.notify_all();
    }
    pub fn progress(&self) -> Progress {
        self.state().progress.clone()
    }
    pub fn pause(&self) {
        self.change(|s| s.progress.paused = true);
    }
    pub fn resume(&self) {
        self.change(|s| s.progress.paused = false);
    }
    /// Has `file` seem to move for `time`, for screens and their tests.
    #[cfg(debug_assertions)]
    pub fn rehearse(&self, name: &str, size: u64, time: Duration) -> Result<()> {
        const STEPS: u64 = 30;
        self.phase(Phase::Fetching);
        let sha256 = Sha256::new("0".repeat(64)).ok_or(Error::Unexpected)?;
        self.show(vec![FileProgress { sha256, name: name.into(), size, done: 0 }]);
        for step in 1..=STEPS {
            self.go()?;
            self.rest(time / STEPS as u32)?;
            self.set_done(0, size * step / STEPS);
        }
        Ok(())
    }
    /// Stops it for good. What was moved so far is found again next time.
    pub fn cancel(&self) {
        self.change(|s| s.cancelled = true);
    }
    pub fn cancelled(&self) -> bool {
        self.state().cancelled
    }
    pub(crate) fn phase(&self, phase: Phase) {
        self.change(|s| s.progress.phase = phase);
    }
    /// The open project has what a pull brought.
    pub fn took(&self, took: Took) {
        self.change(|s| s.progress.took = Some(took));
    }
    /// Waits while it is paused. An error once it is cancelled.
    pub(crate) fn go(&self) -> Result<()> {
        let mut state = self.state();
        while state.progress.paused && !state.cancelled {
            state = self.state.1.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if state.cancelled {
            Err(Error::Stopped)
        } else {
            Ok(())
        }
    }
    fn going(&self) -> bool {
        let state = self.state();
        !state.cancelled && !state.progress.paused
    }
    /// Waits for `time`, or until it is cancelled.
    fn rest(&self, time: Duration) -> Result<()> {
        let until = Instant::now() + time;
        let mut state = self.state();
        loop {
            if state.cancelled {
                return Err(Error::Stopped);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            state = self
                .state
                .1
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    fn busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }
    /// Makes a request until it is answered: one the pause cut short is made
    /// again after it, one that may pass is after a rest.
    pub fn ask<T>(
        &self,
        mut request: impl FnMut(&mut dyn FnMut(Moved) -> bool) -> Result<T>,
    ) -> Result<T> {
        let (mut tries, most) = (0, if self.brief { 2 } else { 6 });
        loop {
            self.go()?;
            let answer = request(&mut |_| self.going());
            let unreached = matches!(answer, Err(Error::Offline));
            if self.state().progress.unreached != unreached {
                self.change(|s| s.progress.unreached = unreached);
            }
            match answer {
                Err(Error::Stopped) => {}
                Err(e) if e.passes() && tries < most => {
                    let after = match &e {
                        Error::Refused(r) => r.retry_after,
                        _ => None,
                    };
                    let rest = after.map_or(Duration::from_millis(500 << tries), Duration::from_secs);
                    tries += 1;
                    self.rest(rest.min(Duration::from_secs(120)))?;
                }
                done => return done,
            }
        }
    }
    pub(crate) fn show(&self, files: Vec<FileProgress>) {
        self.change(|s| s.progress.files = files);
    }
    pub(crate) fn set_done(&self, file: usize, done: u64) {
        self.change(|s| s.progress.files[file].done = done);
    }
    /// [`Transfer::ask`] for so many bytes of each of `files`, one after the
    /// other, counted as they move.
    fn move_bytes<T>(
        &self,
        files: &[(usize, u64)],
        of: fn(Moved) -> u64,
        mut request: impl FnMut(&mut dyn FnMut(Moved) -> bool) -> Result<T>,
    ) -> Result<T> {
        let count = |state: &mut State, mut was: u64, mut now: u64| {
            for &(file, most) in files {
                let (before, after) = (was.min(most), now.min(most));
                let done = &mut state.progress.files[file].done;
                *done = *done - before + after;
                (was, now) = (was - before, now - after);
            }
        };
        let most = files.iter().map(|(_, most)| most).sum();
        self.ask(|_| {
            let mut counted = 0;
            let done = request(&mut |moved| {
                let now = of(moved).min(most);
                let mut state = self.state();
                count(&mut state, counted, now);
                counted = now;
                !state.cancelled && !state.progress.paused
            });
            let end = if done.is_ok() { most } else { 0 };
            self.change(|state| count(state, counted, end));
            done
        })
    }
}

/// How many places a request of so many bytes takes.
fn places(bytes: u64) -> usize {
    if bytes > PIECE_BYTES { LARGE } else { 1 }
}
/// `all` in their order, in pieces for one small request each.
fn pieces<T>(all: impl IntoIterator<Item = T>, takes: impl Fn(&T) -> u64) -> Vec<(Vec<T>, u64)> {
    let mut pieces: Vec<(Vec<T>, u64)> = vec![];
    for one in all {
        let size = takes(&one);
        match pieces.last_mut() {
            Some((piece, bytes)) if piece.len() < PIECE && *bytes + size <= PIECE_BYTES => {
                piece.push(one);
                *bytes += size;
            }
            _ => pieces.push((vec![one], size)),
        }
    }
    pieces
}
/// Does what is in `queue` and what that adds to it, as many at a time as
/// have their `places`. The first failure stops the rest.
fn work<W: Send>(
    transfer: &Transfer,
    queue: VecDeque<W>,
    places: impl Fn(&W) -> usize + Sync,
    run: impl Fn(W) -> Result<Vec<W>> + Sync,
) -> Result<()> {
    struct Shared<W> {
        queue: VecDeque<W>,
        /// Places taken by what runs.
        taken: usize,
        failed: Option<Error>,
        /// Passed on once the others ended, or they would wait for it.
        panicked: Option<Box<dyn Any + Send>>,
    }
    let shared = Mutex::new(Shared {
        queue,
        taken: 0,
        failed: None,
        panicked: None,
    });
    let changed = Condvar::new();
    let lock = || shared.lock().unwrap_or_else(|e| e.into_inner());
    std::thread::scope(|scope| {
        for worker in 0..AT_ONCE {
            let (lock, changed, places, run) = (&lock, &changed, &places, &run);
            scope.spawn(move || {
                loop {
                    let mut state = lock();
                    let (next, takes) = loop {
                        if state.failed.is_some()
                            || state.panicked.is_some()
                            || (state.queue.is_empty() && state.taken == 0)
                        {
                            return;
                        }
                        let takes = state.queue.front().map(places);
                        if (worker == 0 || !transfer.busy())
                            && let Some(takes) = takes.filter(|takes| state.taken + takes <= AT_ONCE)
                            && let Some(next) = state.queue.pop_front()
                        {
                            break (next, takes);
                        }
                        // Looked at again now and then: `busy` tells nobody.
                        state = changed
                            .wait_timeout(state, Duration::from_millis(250))
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    };
                    state.taken += takes;
                    drop(state);
                    let started = Instant::now();
                    let done = catch_unwind(AssertUnwindSafe(|| run(next)));
                    let mut state = lock();
                    state.taken -= takes;
                    match done {
                        Ok(Ok(more)) => {
                            for work in more.into_iter().rev() {
                                state.queue.push_front(work);
                            }
                        }
                        Ok(Err(e)) => {
                            state.failed.get_or_insert(e);
                        }
                        Err(panic) => {
                            state.panicked.get_or_insert(panic);
                        }
                    }
                    drop(state);
                    changed.notify_all();
                    if transfer.busy() {
                        let _ = transfer.rest(started.elapsed().min(Duration::from_secs(5)));
                    }
                }
            });
        }
    });
    let ended = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    if let Some(panic) = ended.panicked {
        resume_unwind(panic);
    }
    match ended.failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

// ── Sending ─────────────────────────────────────────────────────────────────

/// Where the bytes of something to send are.
#[derive(Clone, Debug)]
pub enum Source {
    File(PathBuf),
    /// Inside another file: media in a project file.
    Within { path: PathBuf, offset: u64 },
    Bytes(Arc<Vec<u8>>),
}
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub sha256: Sha256,
    pub size: u64,
    /// As the person knows it.
    pub name: String,
    pub source: Source,
}
fn trouble(name: &str, problem: Problem) -> Error {
    Error::File(FileError {
        name: name.to_owned(),
        problem,
    })
}

/// One read of a source from its start to its end, hashed on the way.
struct Reading {
    file: Option<(File, Stamp)>,
    bytes: Arc<Vec<u8>>,
    at: u64,
    size: u64,
    hasher: sha2::Sha256,
}
/// What tells that a file wasn't changed since it was opened.
#[derive(PartialEq)]
struct Stamp(u64, u64, i64, i64, i64);
impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        Self(meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec(), meta.ctime_nsec())
    }
}
impl Reading {
    fn start(source: &Source, size: u64) -> std::io::Result<Self> {
        let (file, bytes) = match source {
            Source::Bytes(bytes) => (None, bytes.clone()),
            Source::File(path) => (Some((path, 0)), Arc::default()),
            Source::Within { path, offset } => (Some((path, *offset)), Arc::default()),
        };
        let file = file
            .map(|(path, offset)| {
                let mut file = File::open(path)?;
                let stamp = Stamp::of(&file.metadata()?);
                file.seek(SeekFrom::Start(offset))?;
                std::io::Result::Ok((file, stamp))
            })
            .transpose()?;
        Ok(Self {
            file,
            bytes,
            at: 0,
            size,
            hasher: sha2::Sha256::new(),
        })
    }
    /// The next `length` bytes, fewer only at the end.
    fn next(&mut self, length: u64) -> std::io::Result<Vec<u8>> {
        let n = length.min(self.size - self.at) as usize;
        let mut out = vec![0; n];
        match &mut self.file {
            Some((file, _)) => file.read_exact(&mut out)?,
            None => {
                let from = self.bytes.get(self.at as usize..self.at as usize + n);
                out.copy_from_slice(from.ok_or(std::io::ErrorKind::UnexpectedEof)?);
            }
        }
        self.at += n as u64;
        self.hasher.update(&out);
        Ok(out)
    }
    /// Whether what was read, whole, is `sha256` and still what the file has.
    fn is(&self, sha256: &Sha256) -> bool {
        let same = self.file.as_ref().is_none_or(|(file, stamp)| {
            file.metadata().is_ok_and(|now| Stamp::of(&now) == *stamp)
        });
        self.at == self.size && same && hex(self.hasher.clone()) == sha256.as_str()
    }
}
/// The kinds of key in `source`, by their shape; `None` when it can't be
/// read.
pub(crate) fn keys_in_source(
    source: &Source,
    size: u64,
    transfer: &Transfer,
) -> Result<Option<Vec<&'static str>>> {
    struct Stream<'a>(Reading, &'a Transfer);
    impl Read for Stream<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.1.go().map_err(std::io::Error::other)?;
            let part = self.0.next(out.len() as u64)?;
            out[..part.len()].copy_from_slice(&part);
            Ok(part.len())
        }
    }
    let reading = Reading::start(source, size);
    let keys = reading.and_then(|reading| publish_tree::keys_in_file(Stream(reading, transfer)));
    transfer.go()?;
    Ok(keys.ok())
}
fn hex(hasher: sha2::Sha256) -> String {
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// A large file on its way.
struct Large<R> {
    file: usize,
    upload: Uuid,
    part_bytes: u64,
    /// Parts the cloud has already.
    there: HashSet<u32>,
    reading: Mutex<(R, u32)>,
    left: Mutex<u32>,
}
enum Sending {
    Small(Vec<usize>, u64),
    Start(usize),
    Part(Arc<Large<Reading>>),
}
/// Sends files the cloud said it lacks, or the video of a review link.
pub fn send_files(
    cloud: &Cloud,
    whose: Objects<'_>,
    files: &[Outgoing],
    transfer: &Transfer,
) -> Result<()> {
    transfer.show(
        files
            .iter()
            .map(|f| FileProgress {
                sha256: f.sha256.clone(),
                name: f.name.clone(),
                size: f.size,
                done: 0,
            })
            .collect(),
    );
    transfer.phase(Phase::Sending);
    let video = matches!(whose, Objects::Review(_));
    let (large, small): (Vec<_>, Vec<_>) = (0..files.len()).partition(|&i| video || files[i].size > MEDIA_BYTES);
    let mut queue: VecDeque<_> = large.into_iter().map(Sending::Start).collect();
    queue.extend(pieces(small, |&i| files[i].size).into_iter().map(|(batch, bytes)| Sending::Small(batch, bytes)));
    let unread = |file: &Outgoing| {
        let name = file.name.clone();
        move |e: std::io::Error| {
            eprintln!("[cloud] a file to send can't be read: {}", e.kind());
            let cut = e.kind() == std::io::ErrorKind::UnexpectedEof;
            trouble(&name, if cut { Problem::Changed } else { Problem::Missing })
        }
    };
    let takes = |next: &Sending| match next {
        Sending::Small(_, bytes) => places(*bytes),
        _ => LARGE,
    };
    work(transfer, queue, takes, |next| match next {
        Sending::Small(mut batch, _) => {
            transfer.go()?;
            let Objects::Project(project) = whose else { return Err(Error::Unexpected) };
            let mut whole = vec![];
            for &i in &batch {
                let file = &files[i];
                let mut reading = Reading::start(&file.source, file.size).map_err(unread(file))?;
                let bytes = reading.next(file.size).map_err(unread(file))?;
                if !reading.is(&file.sha256) {
                    return Err(trouble(&file.name, Problem::Changed));
                }
                whole.push((file.sha256.clone(), bytes));
            }
            // Said to be cleaned up just now: sent again.
            for _ in 0..5 {
                let parts: Vec<_> = batch.iter().map(|&i| (i, files[i].size)).collect();
                let answer = transfer.move_bytes(&parts, |m| m.sent, |watch| cloud.send_media(project, &whole, watch))?;
                whole.retain(|(sha, _)| !answer.stored.contains(sha));
                if whole.is_empty() {
                    return Ok(vec![]);
                }
                batch.retain(|&i| !answer.stored.contains(&files[i].sha256));
                for &i in &batch {
                    transfer.set_done(i, 0);
                }
                if answer.rejected.iter().any(|r| r.code != "try_again") {
                    return Err(Error::Unexpected);
                }
                transfer.rest(Duration::from_secs(2))?;
            }
            Err(Error::Unexpected)
        }
        Sending::Start(i) => {
            let file = &files[i];
            let (sha, size) = (file.sha256.clone(), file.size);
            let of = if video { UploadOf::Review { sha, size } } else { UploadOf::Media { sha, size } };
            match transfer.ask(|_| cloud.start_upload(whose, &of))? {
                Upload::Stored => {
                    transfer.set_done(i, file.size);
                    Ok(vec![])
                }
                Upload::Checking { id, .. } => {
                    transfer.set_done(i, file.size);
                    finish(cloud, whose, &id, transfer).map(|()| vec![])
                }
                Upload::Open {
                    id,
                    part_bytes,
                    part_count,
                    parts,
                    ..
                } => {
                    if part_bytes == 0 || file.size.div_ceil(part_bytes) != u64::from(part_count) {
                        return Err(Error::Unexpected);
                    }
                    let reading = Reading::start(&file.source, file.size).map_err(unread(file))?;
                    let large = Arc::new(Large {
                        file: i,
                        upload: id,
                        part_bytes,
                        there: parts.into_iter().collect(),
                        reading: Mutex::new((reading, 1)),
                        left: Mutex::new(part_count),
                    });
                    Ok((0..part_count).map(|_| Sending::Part(large.clone())).collect())
                }
            }
        }
        Sending::Part(large) => {
            transfer.go()?;
            let file = &files[large.file];
            let (part, bytes) = {
                let mut reading = large.reading.lock().unwrap_or_else(|e| e.into_inner());
                let part = reading.1;
                reading.1 += 1;
                let bytes = reading.0.next(large.part_bytes).map_err(unread(file))?;
                (part, bytes)
            };
            let length = bytes.len() as u64;
            if large.there.contains(&part) {
                transfer.move_bytes(&[(large.file, length)], |m| m.sent, |_| Ok(()))?;
            } else {
                transfer.move_bytes(&[(large.file, length)], |m| m.sent, |watch| {
                    cloud.send_part(whose, &large.upload, part, bytes.clone(), watch)
                })?;
            }
            let left = {
                let mut left = large.left.lock().unwrap_or_else(|e| e.into_inner());
                *left -= 1;
                *left
            };
            if left > 0 {
                return Ok(vec![]);
            }
            let same = {
                let reading = large.reading.lock().unwrap_or_else(|e| e.into_inner());
                reading.0.is(&file.sha256)
            };
            let sent = if same {
                finish(cloud, whose, &large.upload, transfer)
            } else {
                Err(trouble(&file.name, Problem::Changed))
            };
            // Parts of another file are of no use to the next try.
            if sent.as_ref().is_err_and(|e| {
                matches!(e, Error::File(_)) || e.code() == Some("hash_mismatch")
            }) {
                let _ = cloud.abort_upload(whose, &large.upload);
                return Err(trouble(&file.name, Problem::Changed));
            }
            sent.map(|()| vec![])
        }
    })
}
fn finish(cloud: &Cloud, whose: Objects<'_>, upload: &Uuid, transfer: &Transfer) -> Result<()> {
    while transfer.ask(|_| cloud.finish_upload(whose, upload))? != Finish::Stored {}
    Ok(())
}

/// Sends the Git objects of `ids` the cloud lacks; `load` gives one as a
/// loose object.
pub fn send_objects(
    cloud: &Cloud,
    whose: Objects<'_>,
    ids: &[ObjectId],
    load: &dyn Fn(ObjectId) -> Result<Vec<u8>>,
    transfer: &Transfer,
) -> Result<()> {
    transfer.phase(Phase::Sending);
    let mut lacking = vec![];
    for ids in ids.chunks(MISSING) {
        let named = Missing {
            objects: ids.iter().map(|id| Sha1(*id)).collect(),
            media: vec![],
        };
        lacking.extend(transfer.ask(|_| cloud.missing(whose, &named))?.objects);
    }
    let mut lacking = VecDeque::from(lacking);
    let mut tries = 0;
    // So many bytes at a time are held here, and go side by side.
    while !lacking.is_empty() {
        let (mut batch, mut held) = (Vec::<(Vec<_>, u64)>::new(), 0);
        let mut inflated = 0;
        while held < REQUEST_BYTES
            && let Some(sha) = lacking.pop_front()
        {
            let loose = load(sha.0)?;
            let size = loose_size(&loose).map_err(|e| Error::Here(e.to_string()))? as usize;
            if loose.len().max(size) > OBJECT_BYTES {
                send_large(cloud, whose, sha, loose, transfer)?;
                continue;
            }
            held += loose.len();
            let bytes = loose.len() as u64;
            match batch.last_mut() {
                Some((piece, of))
                    if piece.len() < OBJECT_PIECE
                        && *of + bytes <= PIECE_BYTES
                        && inflated + size <= INFLATED_BYTES =>
                {
                    piece.push((sha, loose));
                    *of += bytes;
                    inflated += size;
                }
                _ => {
                    batch.push((vec![(sha, loose)], bytes));
                    inflated = size;
                }
            }
        }
        if batch.is_empty() {
            continue;
        }
        let again = Mutex::new(vec![]);
        work(transfer, batch.into(), |(_, bytes)| places(*bytes), |(piece, _)| {
            let answer = transfer.ask(|watch| cloud.send_objects(whose, &piece, watch))?;
            for rejected in &answer.rejected {
                eprintln!("[cloud] {} was refused: {}", rejected.sha, rejected.code);
            }
            if answer.rejected.iter().any(|r| r.code != "try_again") {
                return Err(Error::Unexpected);
            }
            let stored: HashSet<_> = answer.stored.into_iter().collect();
            let missed = piece.into_iter().map(|(sha, _)| sha).filter(|sha| !stored.contains(sha));
            again.lock().unwrap_or_else(|e| e.into_inner()).extend(missed);
            Ok(vec![])
        })?;
        let again = again.into_inner().unwrap_or_else(|e| e.into_inner());
        if !again.is_empty() {
            tries += 1;
            if tries > 5 {
                return Err(Error::Unexpected);
            }
            lacking.extend(again);
            transfer.rest(Duration::from_secs(2))?;
        }
    }
    Ok(())
}
fn send_large(
    cloud: &Cloud,
    whose: Objects<'_>,
    sha: Sha1,
    loose: Vec<u8>,
    transfer: &Transfer,
) -> Result<()> {
    let of = UploadOf::Object {
        sha,
        size: loose.len() as u64,
    };
    match transfer.ask(|_| cloud.start_upload(whose, &of))? {
        Upload::Stored => Ok(()),
        Upload::Checking { id, .. } => finish(cloud, whose, &id, transfer),
        Upload::Open {
            id,
            part_bytes,
            parts,
            ..
        } => {
            for (i, bytes) in loose.chunks((part_bytes as usize).max(1)).enumerate() {
                let part = i as u32 + 1;
                if !parts.contains(&part) {
                    transfer.ask(|watch| cloud.send_part(whose, &id, part, bytes.to_vec(), watch))?;
                }
            }
            finish(cloud, whose, &id, transfer)
        }
    }
}

/// Fetches the objects of `want` and their past that `have` doesn't cover and
/// `lacks` says aren't here, handing each answer to `keep`, which checks it.
/// Versions come after the files they hold: one that is here when it is cut
/// off is whole.
pub fn fetch_objects(
    cloud: &Cloud,
    whose: Objects<'_>,
    want: &[ObjectId],
    have: &[ObjectId],
    lacks: &dyn Fn(&[ObjectId]) -> Result<Vec<ObjectId>>,
    keep: &mut dyn FnMut(&[u8]) -> Result<()>,
    transfer: &Transfer,
) -> Result<Vec<ObjectId>> {
    transfer.phase(Phase::Fetching);
    let shas = |ids: &[ObjectId]| ids.iter().map(|id| Sha1(*id)).collect::<Vec<_>>();
    let mut listed = vec![];
    for want in want.chunks(WANTS) {
        let have = &have[..have.len().min(WANTS)];
        listed.extend(transfer.ask(|_| cloud.list_objects(whose, &shas(want), &shas(have)))?);
    }
    let sizes: HashMap<_, _> = listed.iter().map(|o| (o.sha.0, o.size)).collect();
    let ids: Vec<_> = listed.iter().map(|o| o.sha.0).collect();
    // Listed versions first, then folders, then files.
    let mut needed = lacks(&ids)?;
    needed.reverse();
    let mut batches: Vec<(Vec<Sha1>, u64)> = vec![];
    for id in &needed {
        let size = sizes.get(id).copied().unwrap_or(0);
        if size > LARGE_OBJECT_BYTES as u64 + (1 << 20) {
            return Err(Error::Unexpected);
        }
        match batches.last_mut() {
            Some((batch, bytes)) if batch.len() < FRAMES && *bytes + size < REQUEST_BYTES as u64 => {
                batch.push(Sha1(*id));
                *bytes += size + 24;
            }
            _ => batches.push((vec![Sha1(*id)], size + 24)),
        }
    }
    for (batch, _) in batches {
        // The size listed is the server's word: what it may send is ours.
        let limit = LARGE_OBJECT_BYTES + REQUEST_BYTES + (2 << 20);
        let batch = pieces(batch, |sha| sizes.get(&sha.0).copied().unwrap_or(0));
        let came: Vec<_> = batch.iter().map(|_| OnceLock::new()).collect();
        let queue = batch.into_iter().enumerate().collect();
        let done = work(transfer, queue, |(_, (_, bytes))| places(*bytes), |(n, (piece, _))| {
            let frames = transfer.ask(|watch| cloud.fetch_objects(whose, &piece, limit, watch))?;
            let _ = came[n].set(frames);
            Ok(vec![])
        });
        // Also of one that was cut off, up to the first that is missing.
        for frames in came.iter().map_while(OnceLock::get) {
            keep(frames)?;
        }
        done?;
    }
    Ok(ids)
}

// ── Fetching ────────────────────────────────────────────────────────────────

/// A file the project names.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub sha256: Sha256,
    /// As the person knows it.
    pub name: String,
    /// What the project says it is; the cloud must agree.
    pub size: Option<u64>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Fetched {
    /// Given by the cloud: here, checked, in the folder given.
    Here(PathBuf),
    /// The project's own file on this Mac. Nobody gives it.
    Own(PathBuf),
    /// Kept on the drive of whoever pushed it.
    Drive(sync::Stamp),
    /// Taken out of the cloud.
    Removed,
    /// Not this project's: never found by its hash, even if this Mac has it.
    NotShared,
    /// Given, but not what the project says it is, so nothing kept it.
    Unreadable,
}
/// A download under way: `<sha256>.part` and, beside it, which stretches it
/// has.
struct Incoming {
    file: usize,
    sha256: Sha256,
    size: u64,
    url: Mutex<String>,
    part: File,
    got: Mutex<File>,
    left: Mutex<u64>,
}
fn got_path(folder: &Path, sha: &Sha256) -> PathBuf {
    folder.join(format!("{sha}.got"))
}
fn part_path(folder: &Path, sha: &Sha256) -> PathBuf {
    folder.join(format!("{sha}.part"))
}
/// Fetches files into `folder`, each under its hash. `here` may say where
/// this Mac has one already; it is only asked about files the cloud gives.
/// `own` says where the project's own files are, and is asked about those the
/// cloud knows and hasn't. In the order asked.
///
/// The bytes of a sequence read in place say where files on this Mac are.
/// Nobody else's do: such a file is as if it had never been shared.
pub fn fetch_files(
    cloud: &Cloud,
    project: &Uuid,
    files: &[Wanted],
    folder: &Path,
    here: &dyn Fn(&Sha256) -> Option<PathBuf>,
    own: &dyn Fn(&Sha256) -> Option<PathBuf>,
    transfer: &Transfer,
) -> Result<Vec<Fetched>> {
    if files.is_empty() {
        return Ok(vec![]);
    }
    let disk = |name: &str| {
        let name = name.to_owned();
        move |e: std::io::Error| {
            eprintln!("[cloud] a download can't be kept: {e}");
            trouble(&name, Problem::Disk)
        }
    };
    fs::create_dir_all(folder).map_err(disk(&files[0].name))?;
    let mut answers = HashMap::new();
    let hashes: Vec<_> = files.iter().map(|f| f.sha256.clone()).collect();
    for hashes in hashes.chunks(DOWNLOADS) {
        for answer in transfer.ask(|_| cloud.downloads(project, hashes))? {
            answers.insert(answer.sha256().clone(), answer);
        }
    }
    let mut out = vec![];
    let mut fetch: Vec<(usize, u64, String)> = vec![];
    let mut shown = vec![];
    for (i, file) in files.iter().enumerate() {
        let known = |size: u64| file.size.is_none_or(|said| said == size);
        out.push(match answers.get(&file.sha256) {
            Some(Download::Stored { size, url, .. }) if known(*size) => {
                let whole = folder.join(file.sha256.as_str());
                match here(&file.sha256).or_else(|| whole.is_file().then(|| whole.clone())) {
                    Some(path) => Fetched::Here(path),
                    None => {
                        fetch.push((i, *size, url.clone()));
                        shown.push(FileProgress {
                            sha256: file.sha256.clone(),
                            name: file.name.clone(),
                            size: *size,
                            done: 0,
                        });
                        Fetched::Here(whole)
                    }
                }
            }
            Some(Download::Stored { .. }) => return Err(Error::Unexpected),
            Some(Download::Drive { by, .. }) => {
                own(&file.sha256).map_or_else(|| Fetched::Drive(by.clone()), Fetched::Own)
            }
            Some(Download::Removed { .. }) => {
                own(&file.sha256).map_or(Fetched::Removed, Fetched::Own)
            }
            Some(Download::Unknown { .. }) => Fetched::NotShared,
            None => return Err(Error::Unexpected),
        });
    }
    transfer.show(shown);
    transfer.phase(Phase::Fetching);
    // Room for all of it, less what is there from last time.
    let needs: u64 = fetch
        .iter()
        .map(|(i, size, _)| {
            let there = fs::metadata(part_path(folder, &files[*i].sha256));
            size.saturating_sub(there.map_or(0, |m| m.blocks() * 512))
        })
        .sum();
    if let Some((i, ..)) = fetch.iter().max_by_key(|f| f.1)
        && free(folder).is_some_and(|free| free < needs + (1 << 30))
    {
        return Err(trouble(&files[*i].name, Problem::Disk));
    }
    enum Get {
        Start(usize, u64, String),
        Stretch(Arc<Incoming>, u64),
    }
    let queue = fetch
        .into_iter()
        .enumerate()
        .map(|(shown, (_, size, url))| Get::Start(shown, size, url))
        .collect();
    let names = transfer.progress().files;
    let once = Mutex::new(HashSet::new());
    let takes = |next: &Get| match next {
        Get::Start(_, size, _) => places(*size),
        Get::Stretch(incoming, _) => places(incoming.size),
    };
    work(transfer, queue, takes, |next| match next {
        Get::Start(file, size, url) => {
            transfer.go()?;
            let FileProgress { sha256, name, .. } = &names[file];
            let failed = disk(name);
            let (part, got, have) =
                (|| {
                    let open = |path: PathBuf| {
                        File::options().read(true).write(true).create(true).truncate(false).open(path)
                    };
                    let part = open(part_path(folder, sha256))?;
                    let mut got = open(got_path(folder, sha256))?;
                    let mut noted = vec![];
                    if part.metadata()?.len() == size {
                        got.read_to_end(&mut noted)?;
                    } else {
                        got.set_len(0)?;
                        part.set_len(size)?;
                    }
                    let have: HashSet<u64> = noted
                        .chunks_exact(8)
                        .map(|n| u64::from_le_bytes(n.try_into().expect("eight bytes")))
                        .filter(|at| *at < size && at % STRETCH == 0)
                        .collect();
                    std::io::Result::Ok((part, got, have))
                })()
                .map_err(failed)?;
            let left: Vec<u64> = (0..size.div_ceil(STRETCH).max(1))
                .map(|n| n * STRETCH)
                .filter(|at| !have.contains(at))
                .collect();
            let there: u64 = have.iter().map(|at| STRETCH.min(size - at)).sum();
            transfer.set_done(file, there);
            let incoming = Arc::new(Incoming {
                file,
                sha256: sha256.clone(),
                size,
                url: Mutex::new(url),
                part,
                got: Mutex::new(got),
                left: Mutex::new(left.len().max(1) as u64),
            });
            // One that has it all still has to be looked at.
            let left = if left.is_empty() { vec![size] } else { left };
            Ok(left.into_iter().map(|at| Get::Stretch(incoming.clone(), at)).collect())
        }
        Get::Stretch(incoming, at) => {
            let name = &names[incoming.file].name;
            let length = STRETCH.min(incoming.size - at);
            if length > 0 {
                let mut asked = 0;
                let bytes = loop {
                    let url = incoming.url.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let got = transfer.move_bytes(&[(incoming.file, length)], |m| m.received, |watch| {
                        cloud.download(&url, at, length, watch)
                    });
                    match got {
                        // Its address stopped working: asked for again.
                        Err(Error::Refused(r)) if matches!(r.status, 403 | 404 | 410) && asked < 3 => {
                            asked += 1;
                            let sha = std::slice::from_ref(&incoming.sha256);
                            match transfer.ask(|_| cloud.downloads(project, sha))?.pop() {
                                Some(Download::Stored { url, size, .. }) if size == incoming.size => {
                                    *incoming.url.lock().unwrap_or_else(|e| e.into_inner()) = url;
                                }
                                _ => return Err(Error::Refused(r)),
                            }
                        }
                        got => break got?,
                    }
                };
                incoming.part.write_all_at(&bytes, at).map_err(disk(name))?;
                let mut got = incoming.got.lock().unwrap_or_else(|e| e.into_inner());
                got.write_all(&at.to_le_bytes()).map_err(disk(name))?;
            }
            let left = {
                let mut left = incoming.left.lock().unwrap_or_else(|e| e.into_inner());
                *left -= 1;
                *left
            };
            if left > 0 {
                return Ok(vec![]);
            }
            let mut reading = Reading::start(
                &Source::File(part_path(folder, &incoming.sha256)),
                incoming.size,
            )
            .map_err(disk(name))?;
            while reading.at < incoming.size {
                transfer.go()?;
                reading.next(1 << 20).map_err(disk(name))?;
            }
            let _ = fs::remove_file(got_path(folder, &incoming.sha256));
            if reading.is(&incoming.sha256) {
                incoming
                    .part
                    .sync_all()
                    .and_then(|()| {
                        let whole = folder.join(incoming.sha256.as_str());
                        fs::rename(part_path(folder, &incoming.sha256), whole)
                    })
                    .map_err(disk(name))?;
                return Ok(vec![]);
            }
            // A stretch the disk lost or the way changed: from the start, once.
            let _ = fs::remove_file(part_path(folder, &incoming.sha256));
            if once.lock().unwrap_or_else(|e| e.into_inner()).insert(incoming.file) {
                let url = incoming.url.lock().unwrap_or_else(|e| e.into_inner()).clone();
                return Ok(vec![Get::Start(incoming.file, incoming.size, url)]);
            }
            Err(Error::Unexpected)
        }
    })?;
    for got in &mut out {
        if let Fetched::Here(path) = got
            && pm_project_history::is_sequence(path)
        {
            if path.starts_with(folder) {
                let _ = fs::remove_file(path);
            }
            *got = Fetched::NotShared;
        }
    }
    Ok(out)
}
/// Bytes this disk has room for.
fn free(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: a NUL-terminated path and a zeroed struct this call fills.
    unsafe {
        let mut stat: libc::statfs = std::mem::zeroed();
        (libc::statfs(path.as_ptr(), &mut stat) == 0)
            .then(|| stat.f_bavail * u64::from(stat.f_bsize))
    }
}

#[cfg(test)]
mod tests;
