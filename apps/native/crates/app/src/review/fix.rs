//! Has an agent see to a watcher's note. The run can look at this project and
//! change it, and do nothing else: its text is a stranger's. What it changed
//! stands apart until the editor keeps it.
//!
//! A run works in a draft of the project ([`apart`]), so nothing of one that
//! was stopped, failed or was cut off by a quit is ever in the edit. Views
//! follow [`Fixes`].
mod apart;
mod kept;
#[cfg(debug_assertions)]
pub mod made_up;
mod run;
mod words;

use super::links;
use crate::{agent_changes::{Held, hold, release_before}, collab, session::Controller, takes_panel::document_id, versions::Versions};
use apart::{CLOSED, Made, OVERTAKEN};
use gpui::{App, AppContext as _, Context, Global};
use kept::Mark;
use pm_cloud_client::wire::{Sha1, Uuid, reviews::{NoteState, ReviewNote}};
use pm_kernel::{Call, Caller, KernelHandle, Published, Reply, Request, WriteBody};
use pm_model::Node;
use run::{End, Job, Starts};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::{AtomicBool, Ordering}},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// An agent on this Mac that can be held to such a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    Works,
    Ready {
        /// What it did, in a line of its own words.
        says: String,
        /// What changed that a picture doesn't show, a line each.
        changes: Vec<String>,
        /// Where to look at it in the editor's own edit, in seconds.
        at: Option<f64>,
        /// The edit shows it, or is shown without it.
        after: bool,
    },
    /// It changed nothing, and says why.
    Nothing { says: String, at: Option<f64> },
    Failed { says: String },
}

/// In the profile, a file for each note whose fix was kept.
const FOLDER: &str = "review-fixes";
/// As undo names it.
const LABEL: &str = "Review Comment";

/// The notes agents see to, and what was kept of it.
#[derive(Default)]
pub struct Fixes {
    notes: BTreeMap<Uuid, One>,
    waiting: VecDeque<Waits>,
    /// The note of the run under way, and what stops it.
    works: Option<(Uuid, Arc<AtomicBool>)>,
    /// The agent used last.
    used: Option<String>,
    profile: PathBuf,
    kernel: Option<KernelHandle>,
    /// The session each project was last open in, by the projects' own ids.
    open: BTreeMap<String, String>,
    /// As they are in the folder, once read.
    kept: RefCell<BTreeMap<Uuid, Option<Kept>>>,
}
impl Global for Fixes {}
struct One {
    review: Uuid,
    fix: Fix,
    made: Option<Arc<Made>>,
    /// Of the window that shows it.
    preview: Preview,
    /// It is being kept.
    keeps: bool,
}
impl One {
    fn new(review: Uuid, fix: Fix, preview: Preview) -> Self {
        Self { review, fix, made: None, preview, keeps: false }
    }
}
/// A note whose turn hasn't come.
struct Waits {
    review: Uuid,
    note: Uuid,
    at: Place,
    starts: Starts,
}
/// The project a window has open.
#[derive(Clone)]
struct Place {
    kernel: KernelHandle,
    /// Its session.
    project: String,
    versions: Option<Versions>,
    preview: Preview,
}
impl Place {
    fn of(controller: &mut Controller) -> Option<Self> {
        let project = controller.session.as_ref()?.project.clone();
        let (kernel, preview) = (controller.kernel.clone(), controller.fix_preview.clone());
        Some(Self { kernel, project, versions: controller.versions(), preview })
    }
}
/// What a kept fix changed, and the version that was marked with it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Kept {
    review: Uuid,
    document: String,
    #[serde(default)]
    version: Option<String>,
    marks: Vec<Mark>,
}

/// The open edit with a fix in it, to look at: an open gesture that is
/// cancelled before anything is written, so it never reaches history or a
/// file ([`Controller::end_before_preview`]).
#[derive(Clone, Default)]
pub struct Preview {
    shows: Arc<Mutex<Option<Uuid>>>,
    held: Arc<Mutex<Option<Held>>>,
}
fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}
impl Preview {
    fn of(&self, note: &Uuid) -> bool {
        lock(&self.shows).as_ref() == Some(note)
    }
    /// The project is as it was once what is returned has ended.
    pub(crate) fn end(&self, kernel: &KernelHandle) -> Option<JoinHandle<()>> {
        lock(&self.shows).take()?;
        // Waits for one that is just being put in, for it to go before
        // whatever comes next.
        lock(&self.held).take().map(|held| release_before(kernel, held))
    }
    /// Puts it in, off the main thread, unless it was ended by then.
    fn put(&self, note: &Uuid, kernel: &KernelHandle, project: &str, made: &Made) -> Result<(), String> {
        const FAILED: &str = "The change can’t be shown.";
        for _ in 0..5 {
            let now = settled(kernel, project)?;
            let with = made.in_project(&now)?.ok_or(OVERTAKEN)?;
            let with = Node::from_value(with, now.revision());
            let ops = pm_model::ops::diff_node_ops(now.snapshot.root(), Some(&with));
            let mut held = lock(&self.held);
            if !self.of(note) {
                return Ok(());
            }
            if kernel.published(project).is_some_and(|is| is.revision() == now.revision()) {
                *held = Some(hold(kernel, project, WriteBody::Ops(ops), FAILED)?);
                return Ok(());
            }
        }
        Err(FAILED.into())
    }
}
/// The project once no edit is under way in it.
fn settled(kernel: &KernelHandle, project: &str) -> Result<Arc<Published>, String> {
    let began = Instant::now();
    loop {
        let now = kernel.published(project).ok_or(CLOSED)?;
        if now.entry.is_none() {
            return Ok(now);
        }
        if began.elapsed() > Duration::from_secs(5) {
            return Err("The project is busy. Try again.".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
/// Puts what a run made in the project, one undo step. `None`: nothing of it
/// is left.
fn put_in(kernel: &KernelHandle, project: &str, made: &Made) -> Result<Option<Vec<Mark>>, String> {
    for _ in 0..5 {
        let now = settled(kernel, project)?;
        let Some(with) = made.in_project(&now)? else { return Ok(None) };
        let was = now.snapshot.root().ok_or("The project is empty.")?.to_value();
        let marks = kept::marks(&was, &with);
        let call = Call::Restore {
            project: with,
            label: LABEL.into(),
            fonts: None,
            expected_revision: now.revision(),
            expected_document: now.snapshot.doc_id,
        };
        match kernel.call(project, Request::new(Caller::native(), call)).wait().ok_or(CLOSED)?.map(|ack| ack.reply) {
            Ok(Reply::Throw(why)) => return Err(why.to_string()),
            Ok(_) => return Ok(Some(marks)),
            // Edited in between.
            Err(_) if kernel.published(project).is_none_or(|is| is.revision() != now.revision()) => {}
            Err(why) => return Err(why.to_string()),
        }
    }
    Err("The project is busy. Try again.".into())
}

impl Fixes {
    /// The project whose own id is `document`, if it is open.
    fn published(&self, document: &str) -> Option<Arc<Published>> {
        let published = self.kernel.as_ref()?.published(self.open.get(document)?)?;
        (document_id(&published).as_deref() == Some(document)).then_some(published)
    }
    fn file(&self, note: &Uuid) -> PathBuf {
        self.profile.join(FOLDER).join(format!("{note}.json"))
    }
    fn kept(&self, note: &Uuid) -> Option<Kept> {
        let read = || serde_json::from_slice(&fs::read(self.file(note)).ok()?).ok();
        self.kept.borrow_mut().entry(note.clone()).or_insert_with(read).clone()
    }
    fn keep(&self, note: &Uuid, kept: Kept) {
        let file = self.file(note);
        let write = |folder: &Path| -> std::io::Result<()> {
            fs::create_dir_all(folder)?;
            Ok(pm_agents::runtime::atomic_write(&file, &serde_json::to_vec(&kept)?)?)
        };
        if let Err(e) = file.parent().map_or(Ok(()), write) {
            eprintln!("{FOLDER}: {e}");
        }
        self.kept.borrow_mut().insert(note.clone(), Some(kept));
    }
    fn stands(&self, note: &Uuid) -> bool {
        let Some(kept) = self.kept(note) else { return true };
        let Some(published) = self.published(&kept.document) else { return true };
        published.snapshot.root().is_some_and(|root| kept::stands(&kept.marks, root))
    }
}
/// Once, at launch.
pub fn init(kernel: KernelHandle, profile: &Path, cx: &mut App) {
    cx.set_global(Fixes { kernel: Some(kernel), profile: profile.to_owned(), ..Default::default() });
}
/// The project whose own id is `document` is open in session `project`.
pub fn opened(document: &str, project: &str, cx: &mut App) {
    if cx.try_global::<Fixes>().is_some_and(|fixes| fixes.open.get(document).is_none_or(|is| is != project)) {
        cx.global_mut::<Fixes>().open.insert(document.into(), project.into());
    }
}

/// Those that can, the one used last first. Not while an editor is updated.
pub fn agents(cx: &App) -> Vec<Agent> {
    let runtime = crate::entry::editors(cx).into_iter().find_map(|editor| editor.read(cx).builtins.runtime.clone());
    let held = runtime.map(|runtime| runtime.held_agents()).unwrap_or_default();
    used_first(held.into_iter().map(|(id, name)| Agent { id: id.name().into(), name: name.into() }).collect(), cx)
}
pub(super) fn used_first(mut agents: Vec<Agent>, cx: &App) -> Vec<Agent> {
    let used = cx.try_global::<Fixes>().and_then(|fixes| fixes.used.as_ref());
    agents.sort_by_key(|agent| used != Some(&agent.id));
    agents
}
pub fn state(note: &Uuid, cx: &App) -> Option<Fix> {
    let one = cx.try_global::<Fixes>()?.notes.get(note)?;
    let mut fix = one.fix.clone();
    if let Fix::Ready { after, .. } = &mut fix {
        *after = one.preview.of(note);
    }
    Some(fix)
}
/// What was kept for `note` is still in the edit: not undone since, nor all of
/// it replaced. Also true where nobody can tell: it was done by hand, or its
/// project isn't open.
pub fn still_there(note: &Uuid, cx: &App) -> bool {
    cx.try_global::<Fixes>().is_none_or(|fixes| fixes.stands(note))
}
/// The notes of a link as the edit has them: with the fix that did it undone,
/// one is there to be done again.
pub fn notes(review: &Uuid, cx: &App) -> Vec<ReviewNote> {
    let mut notes = links::notes(review, cx);
    for note in notes.iter_mut().filter(|note| note.state == NoteState::Done && !still_there(&note.id, cx)) {
        note.state = NoteState::Open;
    }
    notes
}
/// The editor calls it done, whatever became of the fix.
pub fn by_hand(note: &Uuid, cx: &mut App) {
    if !still_there(note, cx) {
        let fixes = cx.global::<Fixes>();
        // Gone, or there was none.
        let _ = fs::remove_file(fixes.file(note));
        fixes.kept.borrow_mut().insert(note.clone(), None);
    }
}
/// Each note is a run of its own, one after the other.
pub fn start(controller: &mut Controller, review: &Uuid, notes: Vec<Uuid>, agent: &Agent, cx: &mut Context<Controller>) {
    let runtime = controller.builtins.runtime.clone().ok_or("The agents aren’t ready yet.".to_owned());
    let starts = runtime.and_then(|runtime| {
        let held = runtime.held_agents().into_iter().find(|(id, _)| id.name() == agent.id);
        let (provider, _) = held.ok_or(format!("{} isn’t connected.", agent.name))?;
        runtime.held_starter(provider).map(run::starts)
    });
    if let Some(fixes) = cx.has_global::<Fixes>().then(|| cx.global_mut::<Fixes>()) {
        fixes.used = Some(agent.id.clone());
    }
    if let Some(at) = Place::of(controller) {
        begin(&at, review, notes, &starts, cx);
    }
}
fn begin(at: &Place, review: &Uuid, notes: Vec<Uuid>, starts: &Result<Starts, String>, cx: &mut App) {
    if !cx.has_global::<Fixes>() {
        return;
    }
    let fixes = cx.global_mut::<Fixes>();
    for note in notes {
        if fixes.notes.get(&note).is_some_and(|one| one.fix == Fix::Works || one.keeps) {
            continue;
        }
        if at.preview.of(&note) {
            at.preview.end(&at.kernel);
        }
        let fix = match starts {
            Ok(starts) => {
                fixes.waiting.push_back(Waits { review: review.clone(), note: note.clone(), at: at.clone(), starts: starts.clone() });
                Fix::Works
            }
            Err(says) => Fix::Failed { says: says.clone() },
        };
        fixes.notes.insert(note, One::new(review.clone(), fix, at.preview.clone()));
    }
    cx.defer(next);
}
/// The next note's turn, once no other has it.
fn next(cx: &mut App) {
    let fixes = cx.global_mut::<Fixes>();
    if fixes.works.is_some() {
        return;
    }
    let Some(one) = fixes.waiting.pop_front() else { return };
    let stop = Arc::new(AtomicBool::new(false));
    fixes.works = Some((one.note.clone(), stop.clone()));
    let note = links::notes(&one.review, cx).into_iter().find(|note| note.id == one.note);
    let review = links::review(&one.review, cx);
    let video = note.as_ref().zip(review).and_then(|(note, review)| review.videos.into_iter().find(|video| video.id == note.video_id));
    let Some((note, video)) = note.zip(video) else {
        return ended(&one, &stop, Err("The note isn’t there any more.".into()), cx);
    };
    let here = links::still(&one.review, &note, cx).and_then(|file| fs::read(file).ok());
    if here.is_some() || !note.still {
        return launch(one, stop, note, video, here, cx);
    }
    let (review, id) = (one.review.clone(), note.id.clone());
    collab::run(cx, move |cloud| cloud.note_still(&review, &id), move |jpeg, cx| launch(one, stop, note, video, jpeg.ok(), cx));
}
fn launch(
    one: Waits,
    stop: Arc<AtomicBool>,
    note: pm_cloud_client::wire::reviews::ReviewNote,
    video: pm_cloud_client::wire::reviews::ReviewVideo,
    picture: Option<Vec<u8>>,
    cx: &mut App,
) {
    let Place { kernel, project, versions, .. } = one.at.clone();
    let job = Job { kernel, project, versions, starts: one.starts.clone(), note, video, picture };
    let (tx, rx) = async_channel::bounded(1);
    let stops = stop.clone();
    let spawned = std::thread::Builder::new().name("pm-review-fix".into()).spawn(move || drop(tx.send_blocking(job.work(&stops))));
    if let Err(e) = spawned {
        return ended(&one, &stop, Err(e.to_string()), cx);
    }
    cx.spawn(async move |cx| {
        let end = rx.recv().await.unwrap_or(Err("The agent’s run broke off.".into()));
        cx.update(|cx| ended(&one, &stop, end, cx));
    })
    .detach();
}
fn ended(one: &Waits, stop: &AtomicBool, end: Result<Option<End>, String>, cx: &mut App) {
    let fixes = cx.global_mut::<Fixes>();
    fixes.works = None;
    // One that was stopped may wait for another turn by now.
    if !stop.load(Ordering::Relaxed) {
        let mut made = None;
        let fix = match end {
            Ok(None) => Fix::Failed { says: "The agent was stopped.".into() },
            Ok(Some(End::Nothing { says, at })) => Fix::Nothing { says, at },
            Ok(Some(End::Ready { says, changes, at, made: is })) => {
                made = Some(Arc::new(is));
                Fix::Ready { says, changes, at, after: false }
            }
            Err(says) => Fix::Failed { says },
        };
        fixes.notes.insert(one.note.clone(), One { made, ..One::new(one.review.clone(), fix, one.at.preview.clone()) });
    }
    cx.defer(next);
}
/// Nothing of it stays.
pub fn stop(note: &Uuid, cx: &mut App) {
    if !cx.has_global::<Fixes>() {
        return;
    }
    let fixes = cx.global_mut::<Fixes>();
    if fixes.notes.get(note).is_none_or(|one| one.fix != Fix::Works) {
        return;
    }
    fixes.notes.remove(note);
    fixes.waiting.retain(|one| one.note != *note);
    if let Some((_, stop)) = fixes.works.as_ref().filter(|(works, _)| works == note) {
        stop.store(true, Ordering::Relaxed);
    }
}
/// What `note`'s run made, while it is to be kept or not.
fn made(note: &Uuid, cx: &App) -> Option<Arc<Made>> {
    let one = cx.try_global::<Fixes>()?.notes.get(note)?;
    one.made.clone().filter(|_| !one.keeps)
}
fn failed(note: &Uuid, says: String, cx: &mut App) {
    if let Some(one) = cx.global_mut::<Fixes>().notes.get_mut(note) {
        *one = One::new(one.review.clone(), Fix::Failed { says }, one.preview.clone());
    }
}
/// Shows the edit with it, or as it is.
pub fn show(controller: &mut Controller, note: &Uuid, after: bool, cx: &mut Context<Controller>) {
    let (Some(made), false) = (made(note, cx), controller.fix_preview.of(note) == after) else { return };
    // It is made in the editor's own edit, and looked at there.
    if after {
        super::flip::leave(controller, cx);
    }
    controller.end_before_preview();
    // Its views follow which of the two is shown.
    cx.global_mut::<Fixes>();
    if let Some(at) = Place::of(controller).filter(|_| after) {
        look(at, note, made, cx);
    }
}
fn look(at: Place, note: &Uuid, made: Arc<Made>, cx: &mut App) {
    *lock(&at.preview.shows) = Some(note.clone());
    let (note, preview) = (note.clone(), at.preview.clone());
    let put = cx.background_spawn(async move { at.preview.put(&note, &at.kernel, &at.project, &made).map_err(|says| (note, says)) });
    cx.spawn(async move |cx| {
        if let Err((note, says)) = put.await {
            cx.update(|cx| {
                if preview.of(&note) {
                    lock(&preview.shows).take();
                    failed(&note, says, cx);
                }
            });
        }
    })
    .detach();
}
/// One undo step. The note is done.
pub fn keep(controller: &mut Controller, note: &Uuid, cx: &mut Context<Controller>) {
    let Some(document) = controller.published.as_deref().and_then(document_id) else { return };
    let (Some(made), Some(at)) = (made(note, cx), Place::of(controller)) else { return };
    // The project takes nothing while what the watcher saw is looked at.
    super::flip::leave(controller, cx);
    let was = at.preview.end(&at.kernel);
    controller.end_before_preview();
    let this = cx.weak_entity();
    keep_in(at, was, document, note, made, cx, move |says, cx| {
        let _ = this.update(cx, |this, cx| this.say(says, cx));
    });
}
fn keep_in(
    at: Place,
    was: Option<JoinHandle<()>>,
    document: String,
    note: &Uuid,
    made: Arc<Made>,
    cx: &mut App,
    say: impl FnOnce(String, &mut App) + 'static,
) {
    if let Some(one) = cx.global_mut::<Fixes>().notes.get_mut(note) {
        one.keeps = true;
    }
    opened(&document, &at.project, cx);
    let put = cx.background_spawn(async move {
        if let Some(was) = was {
            let _ = was.join();
        }
        put_in(&at.kernel, &at.project, &made)
    });
    let note = note.clone();
    cx.spawn(async move |cx| {
        let put = put.await;
        cx.update(|cx| match put {
            Ok(Some(marks)) => {
                let fixes = cx.global_mut::<Fixes>();
                let Some(One { review, .. }) = fixes.notes.remove(&note) else { return };
                fixes.keep(&note, Kept { review: review.clone(), document, version: None, marks });
                links::see_to(&review, &note, NoteState::Done, None, cx, say);
            }
            Ok(None) => failed(&note, OVERTAKEN.into(), cx),
            Err(says) => {
                // It can be tried again.
                if let Some(one) = cx.global_mut::<Fixes>().notes.get_mut(&note) {
                    one.keeps = false;
                }
                say(says, cx);
            }
        });
    })
    .detach();
}
/// Only what this run changed goes: what the editor did meanwhile stays.
pub fn refuse(controller: &mut Controller, note: &Uuid, cx: &mut Context<Controller>) {
    if !cx.has_global::<Fixes>() {
        return;
    }
    if controller.fix_preview.of(note) {
        controller.fix_preview.end(&controller.kernel);
    }
    let notes = &mut cx.global_mut::<Fixes>().notes;
    if notes.get(note).is_some_and(|one| one.fix != Fix::Works && !one.keeps) {
        notes.remove(note);
    }
}
/// The project was saved: the notes whose fixes are in that version are done
/// in it.
pub fn saved(controller: &mut Controller, cx: &mut Context<Controller>) {
    let Some(published) = controller.published.clone() else { return };
    let in_it = untold(&published, cx);
    let Some(open) = controller.open_project().filter(|_| !in_it.is_empty()) else { return };
    let version = cx.background_spawn(async move {
        let kept = open.keeper.versioned(&open.project, Duration::from_secs(30)).ok()?;
        let history = pm_project_history::ProjectHistory::open(&open.profile, &open.project).ok()?;
        history.head().ok()?.filter(|_| kept).map(Sha1)
    });
    cx.spawn(async move |_, cx| {
        if let Some(version) = version.await {
            cx.update(|cx| tell_version(in_it, version, cx));
        }
    })
    .detach();
}
/// The notes that are done by a fix `published` has, and nobody knows yet in
/// which version, each with its link.
fn untold(published: &Published, cx: &App) -> Vec<(Uuid, Uuid)> {
    let (Some(document), Some(fixes), Some(root)) = (document_id(published), cx.try_global::<Fixes>(), published.snapshot.root()) else { return vec![] };
    let of = |review: Uuid| {
        let done = links::notes(&review, cx).into_iter().filter(|note| note.state == NoteState::Done);
        let untold = done.filter(|note| fixes.kept(&note.id).is_some_and(|kept| kept.version.is_none() && kept::stands(&kept.marks, root)));
        untold.map(|note| (review.clone(), note.id)).collect::<Vec<_>>()
    };
    links::of(&document, cx).into_iter().flat_map(|review| of(review.id)).collect()
}
fn tell_version(notes: Vec<(Uuid, Uuid)>, version: Sha1, cx: &mut App) {
    for (review, note) in notes {
        let fixes = cx.global::<Fixes>();
        let Some(kept) = fixes.kept(&note) else { continue };
        fixes.keep(&note, Kept { version: Some(version.to_string()), ..kept });
        // It is done either way; only which version isn't told.
        links::see_to(&review, &note, NoteState::Done, Some(version), cx, |why, _| eprintln!("a note's version: {why}"));
    }
}

#[cfg(test)]
mod real_tests;
#[cfg(test)]
mod tests;
