//! The running app's windows and the project each one shows. The app owns the
//! kernel actor; each editor window owns its project and reports it here, and
//! the key window is where MCP acts. `Automation` attaches to this instead of
//! opening a second kernel. All waits here belong on MCP workers, never main.
use crate::{Error, Result};
use pm_kernel::{
    KernelHandle, Published,
    session::{SessionHandle, SessionSource, ShellCall, ShellReply},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
};

const EXCLUSIVE_OPERATION: isize = -1;

pub struct Host {
    pub kernel: KernelHandle,
    pub profile: PathBuf,
    windows: Mutex<Windows>,
    presence: Mutex<
        std::collections::HashMap<String, std::collections::VecDeque<crate::presence::Presence>>,
    >,
    /// 0 = idle, > 0 = active shared read/panel operations, -1 = exclusive session transition.
    operations: Arc<AtomicIsize>,
    /// Until when new shared operations wait, so that an import gets its turn
    /// between an agent's calls (`request_turn`).
    turn: Mutex<Option<std::time::Instant>>,
    /// The tool that last took the exclusive fence, and when: named when
    /// another call is turned away while it holds it.
    exclusive_by: Mutex<Option<(String, std::time::Instant)>>,
    /// The project whose open waits on a person's recovery choice.
    deciding: Mutex<Option<String>>,
    pending_opens: Mutex<crate::recovery::PendingOpens>,
    pub closing: AtomicBool,
    paused: Mutex<std::collections::HashSet<String>>,
    held: Mutex<std::collections::HashSet<String>>,
    /// Held agent writes that replaced the person's values, by project,
    /// until the project's window shows them.
    overwrites: Mutex<std::collections::HashMap<String, Vec<crate::overwrite::Overwrite>>>,
    recent_turn: Mutex<std::collections::HashMap<String, ProjectTurns>>,
    pause_changed: std::sync::Condvar,
    extension_state: Mutex<std::collections::BTreeMap<u64, ProjectExtensions>>,
}
/// A built-in run can reconnect during final verification. Each connection
/// that changes the document contributes its own history writer.
#[derive(Clone, Default)]
pub struct RecentTurn {
    pub writers: Vec<(pm_kernel::Writer, String)>,
}
/// How many finished built-in runs keep their writers for a Changes card.
const KEPT_RUNS: usize = 16;
/// How many Undo and Redo steps of one run's card are followed.
const KEPT_FRAMES: usize = 32;
#[derive(Default)]
struct ProjectTurns {
    document: u64,
    builtin_run: Option<String>,
    builtin: RecentTurn,
    external: RecentTurn,
    show_builtin: bool,
    builtin_working: bool,
    /// Finished built-in runs, oldest first, with the writers whose steps
    /// still hold their edits.
    runs: Vec<(String, RecentTurn)>,
    /// Runs taken back by Undo: the writer of the Undo step and its label.
    undone: Vec<(String, pm_kernel::Writer, String)>,
    /// Each run its Changes card took back or redid, oldest first: the
    /// steps that decide how it stands ([`Frame`]).
    frames: Vec<(String, Vec<Frame>)>,
    /// How deep history was when each run ended (`HistorySummary::applied`).
    depths: Vec<(String, usize)>,
    /// Every run's writers in the order each first changed the document.
    order: Vec<(String, pm_kernel::Writer)>,
}
/// One step deciding how a run stands while that step holds in history:
/// the run's own edits (applied), the Undo that took them back (not
/// applied), or the Redo that undid that Undo (applied). Ordinary Undo and
/// Redo move which of them holds.
#[derive(Clone, Debug)]
struct Frame {
    writers: Vec<(pm_kernel::Writer, String)>,
    applied: bool,
    /// How deep history was with this step applied: ordinary Undo and Redo
    /// move history's depth past it. `None`: not known.
    depth: Option<usize>,
    /// Its step's label in history (empty for the run's own edits).
    step: String,
}
/// One of a run's frames ([`Host::run_frames`]).
#[derive(Clone, Debug, PartialEq)]
pub struct RunFrame {
    pub writers: Vec<pm_kernel::Writer>,
    pub applied: bool,
    pub depth: Option<usize>,
    /// Its step's label in history (a card's Undo or Redo step).
    pub label: String,
}
#[derive(Clone, Default)]
pub struct ProjectExtensions {
    pub root: Option<PathBuf>,
    pub excluded: std::collections::BTreeSet<String>,
    pub report: Value,
}

impl ProjectTurns {
    fn bind_document(&mut self, document: u64) {
        if self.document != document {
            *self = Self { document, ..Self::default() };
        }
    }

    fn begin_builtin(&mut self, run: &str) {
        if let Some(previous) = self.builtin_run.take()
            && !self.builtin.writers.is_empty()
        {
            self.runs.retain(|(id, _)| *id != previous);
            self.runs.push((previous, std::mem::take(&mut self.builtin)));
            let over = self.runs.len().saturating_sub(KEPT_RUNS);
            self.runs.drain(..over);
        }
        self.builtin_run = Some(run.into());
        self.builtin = RecentTurn::default();
        self.builtin_working = true;
        self.show_builtin = true;
    }

    /// The writers whose steps hold run `run`'s edits now.
    fn writers_of(&self, run: &str) -> Vec<(pm_kernel::Writer, String)> {
        if self.builtin_run.as_deref() == Some(run) {
            return self.builtin.writers.clone();
        }
        self.runs
            .iter()
            .find(|(id, _)| id == run)
            .map(|(_, turn)| turn.writers.clone())
            .unwrap_or_default()
    }

    /// Adds `frame` on top of run `run`'s frames; its first frame is its
    /// own edits (`own`).
    fn push_frame(&mut self, run: &str, own: Vec<(pm_kernel::Writer, String)>, frame: Frame) {
        let at = match self.frames.iter().position(|(id, _)| id == run) {
            Some(at) => at,
            None => {
                let depth = self.depths.iter().find(|(id, _)| id == run).map(|(_, d)| *d);
                self.frames.push((run.into(), vec![Frame { writers: own, applied: true, depth, step: String::new() }]));
                let over = self.frames.len().saturating_sub(KEPT_RUNS);
                self.frames.drain(..over);
                self.frames.len() - 1
            }
        };
        let frames = &mut self.frames[at].1;
        frames.push(frame);
        let over = frames.len().saturating_sub(KEPT_FRAMES);
        frames.drain(1..1 + over);
    }

    fn set_writers(&mut self, run: &str, writers: Vec<(pm_kernel::Writer, String)>) {
        if self.builtin_run.as_deref() == Some(run) {
            self.builtin.writers = writers;
        } else if let Some((_, turn)) = self.runs.iter_mut().find(|(id, _)| id == run) {
            turn.writers = writers;
        } else if !writers.is_empty() {
            self.runs.push((run.into(), RecentTurn { writers }));
        }
    }
}

/// Slot 0 is a windowless host's (the headless MCP server): its only project.
const WINDOWLESS: u64 = 0;
#[derive(Default)]
struct Windows {
    /// Each editor window's project, and how to tell that window MCP changed it.
    slots: std::collections::BTreeMap<u64, Slot>,
    /// The key editor window: where MCP opens and which project it means by default.
    active: Option<u64>,
    /// Projects one window handed over to another that is still opening
    /// (see `Host::hand_over`): in no slot until that window shows them.
    moving: Vec<SessionHandle>,
    /// The project MCP means by default while no window has it in front: one
    /// that is moving, or waits behind another. Until a window becomes key.
    leading: Option<SessionHandle>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct RecoveringWindow {
    project: Option<String>,
    name: String,
}
#[derive(Default)]
struct Slot {
    /// What the window shows (it reports it).
    shown: Option<SessionHandle>,
    /// What MCP placed there and the window hasn't taken yet, oldest first:
    /// agents can open several before the window catches up.
    placed: std::collections::VecDeque<SessionHandle>,
    changed: Option<async_channel::Sender<()>>,
    /// The window has yet to reopen the project it showed at the last quit
    /// (or closes, having failed to): what MCP placed goes to another if it can.
    restoring: bool,
    /// Set while this window waits on a human recovery or extension consent choice.
    recovering: Option<RecoveringWindow>,
}
impl Slot {
    /// What the window shows, or is about to.
    fn session(&self) -> Option<&SessionHandle> {
        self.placed.back().or(self.shown.as_ref())
    }
    fn is_recovering(&self) -> bool {
        self.recovering.is_some()
    }
}
impl Windows {
    fn target(&self) -> u64 {
        self.active
            .filter(|w| self.slots.contains_key(w))
            .or_else(|| self.slots.keys().copied().find(|w| *w != WINDOWLESS))
            .unwrap_or(WINDOWLESS)
    }
    /// Where MCP opens a project: the key window if it's empty and not awaiting
    /// recovery, else another non-recovering empty window, else the key window
    /// if not recovering, else another non-recovering window, else WINDOWLESS.
    /// A window yet to reopen its own project comes after all the others.
    /// Never displaces a window currently holding a human recovery choice.
    fn open_target(&self) -> u64 {
        let target = self.target();
        let ready = |w: &u64| {
            *w != WINDOWLESS
                && self.slots.get(w).is_some_and(|s| !s.is_recovering() && !s.restoring)
        };
        let empty_free = |w: &u64| {
            (ready(w) || *w == WINDOWLESS)
                && self.slots.get(w).is_some_and(|s| s.session().is_none())
        };
        if empty_free(&target) {
            return target;
        }
        if let Some(w) = self
            .slots
            .keys()
            .copied()
            .find(|w| *w != WINDOWLESS && empty_free(w))
        {
            return w;
        }
        if ready(&target) {
            return target;
        }
        if let Some(w) = self.slots.keys().copied().find(ready) {
            return w;
        }
        if self.slots.get(&target).is_some_and(|s| !s.is_recovering()) {
            return target;
        }
        self.slots
            .keys()
            .copied()
            .find(|w| *w != WINDOWLESS && self.slots.get(w).is_some_and(|s| !s.is_recovering()))
            .unwrap_or(WINDOWLESS)
    }
    /// Projects waiting for a window wait for `target` instead, which is told.
    /// The one MCP means by default (`was`, from before) stays it.
    fn wait_in(
        &mut self,
        target: u64,
        waiting: std::collections::VecDeque<SessionHandle>,
        was: Option<SessionHandle>,
    ) {
        let slot = self.slots.get_mut(&target).expect("target slot");
        slot.placed.extend(waiting);
        if !slot.placed.is_empty()
            && let Some(tx) = &slot.changed
        {
            let _ = tx.try_send(());
        }
        let was = was.filter(|s| self.showing(&s.project).is_some_and(|(_, now)| now == *s));
        if was.is_some() && self.meant() != was {
            self.leading = was;
        }
    }
    /// What `Host::current` answers, unless `leading` has closed.
    fn meant(&self) -> Option<SessionHandle> {
        self.leading
            .as_ref()
            .or_else(|| self.slots.get(&self.target())?.session())
            .cloned()
    }
    fn showing(&self, project: &str) -> Option<(u64, SessionHandle)> {
        self.slots.iter().find_map(|(w, slot)| {
            slot.placed
                .iter()
                .chain(&slot.shown)
                .find(|s| s.project == project)
                .map(|s| (*w, s.clone()))
        })
    }
}
/// An owned, nonblocking fence for app session transitions (exclusive) or
/// concurrent non-transition tool calls (shared). Never held by a UI gesture.
pub struct Operation {
    counter: Arc<AtomicIsize>,
    exclusive: bool,
}
impl Drop for Operation {
    fn drop(&mut self) {
        if self.exclusive {
            self.counter.store(0, Ordering::Release);
        } else {
            self.counter.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
impl Host {
    pub fn new(kernel: KernelHandle, profile: PathBuf) -> Arc<Self> {
        let mut windows = Windows::default();
        windows.slots.insert(WINDOWLESS, Slot::default());
        Arc::new(Self {
            kernel,
            profile,
            windows: Mutex::new(windows),
            presence: Mutex::default(),
            operations: Arc::new(AtomicIsize::new(0)),
            turn: Mutex::new(None),
            exclusive_by: Mutex::new(None),
            deciding: Mutex::new(None),
            pending_opens: Mutex::default(),
            closing: AtomicBool::new(false),
            paused: Mutex::default(),
            recent_turn: Mutex::default(),
            held: Mutex::default(),
            overwrites: Mutex::default(),
            pause_changed: std::sync::Condvar::new(),
            extension_state: Mutex::default(),
        })
    }
    pub fn begin_builtin_turn(&self, project: &str, run: &str) {
        let mut recent = self.recent_turn.lock().unwrap();
        let Some(view) = self.kernel.published(project) else {
            return;
        };
        let turns = recent.entry(project.into()).or_default();
        turns.bind_document(view.snapshot.doc_id);
        if turns.builtin_run.as_deref() != Some(run) {
            turns.begin_builtin(run);
        }
    }

    pub fn finish_builtin_turn(&self, project: &str, document: u64) {
        if let Some(turns) = self.recent_turn.lock().unwrap().get_mut(project)
            && turns.document == document
        {
            turns.builtin_working = false;
        }
    }

    pub fn record_turn(
        &self,
        project: &str,
        document: u64,
        owner: Option<&str>,
        writer: pm_kernel::Writer,
        label: &str,
    ) {
        let mut recent = self.recent_turn.lock().unwrap();
        if self.kernel.published(project).is_none_or(|view| view.snapshot.doc_id != document) {
            return;
        }
        let turns = recent.entry(project.into()).or_default();
        turns.bind_document(document);
        if let Some(run) = owner {
            if turns.builtin_run.is_none() {
                // An app-wide run can open its project after it starts.
                turns.begin_builtin(run);
            }
            // A run still writing after a later one began (a background
            // thread's) keeps its own writers.
            let turn = if turns.builtin_run.as_deref() == Some(run) {
                &mut turns.builtin
            } else if let Some(at) = turns.runs.iter().position(|(id, _)| id == run) {
                &mut turns.runs[at].1
            } else {
                turns.runs.push((run.into(), RecentTurn::default()));
                let over = turns.runs.len().saturating_sub(KEPT_RUNS);
                turns.runs.drain(..over);
                &mut turns.runs.last_mut().expect("just pushed").1
            };
            if let Some((_, title)) = turn.writers.iter_mut().find(|(w, _)| *w == writer) {
                *title = label.into();
            } else {
                turn.writers.push((writer, label.into()));
            }
            if !turns.order.iter().any(|(_, w)| *w == writer) {
                turns.order.push((run.into(), writer));
                let over = turns.order.len().saturating_sub(KEPT_RUNS * 8);
                turns.order.drain(..over);
            }
        } else {
            turns.external.writers = vec![(writer, label.into())];
            if !turns.builtin_working {
                turns.show_builtin = false;
            }
        }
    }

    pub fn latest_turn(&self, project: &str, document: u64) -> Option<RecentTurn> {
        let recent = self.recent_turn.lock().unwrap();
        let turns = recent.get(project).filter(|turns| turns.document == document)?;
        let turn = if turns.show_builtin { &turns.builtin } else { &turns.external };
        (!turn.writers.is_empty()).then(|| turn.clone())
    }

    /// Retire only the writer we actually processed. A newer session may have
    /// published a different turn while the kernel was undoing this one.
    pub fn forget_turn_writer(&self, project: &str, document: u64, writer: pm_kernel::Writer) {
        if let Some(turns) = self.recent_turn.lock().unwrap().get_mut(project)
            && turns.document == document
        {
            turns.builtin.writers.retain(|(owner, _)| *owner != writer);
            turns.external.writers.retain(|(owner, _)| *owner != writer);
            for (_, turn) in &mut turns.runs {
                turn.writers.retain(|(owner, _)| *owner != writer);
            }
        }
    }

    /// Every built-in run's writers on `document`, in the order each first
    /// changed it.
    pub fn writer_order(&self, project: &str, document: u64) -> Vec<(String, pm_kernel::Writer)> {
        let recent = self.recent_turn.lock().unwrap();
        recent
            .get(project)
            .filter(|turns| turns.document == document)
            .map(|turns| turns.order.clone())
            .unwrap_or_default()
    }

    /// The built-in run the latest turn is, when the latest turn is one.
    pub fn latest_builtin_run(&self, project: &str, document: u64) -> Option<String> {
        let recent = self.recent_turn.lock().unwrap();
        let turns = recent.get(project).filter(|turns| turns.document == document)?;
        turns.show_builtin.then(|| turns.builtin_run.clone()).flatten()
    }

    /// The writers whose steps still hold built-in run `run`'s edits on
    /// `document`, with their labels: the running or latest run, or one of
    /// the last finished ones.
    pub fn run_turn(&self, project: &str, document: u64, run: &str) -> Option<RecentTurn> {
        let recent = self.recent_turn.lock().unwrap();
        let turns = recent.get(project).filter(|turns| turns.document == document)?;
        let turn = if turns.builtin_run.as_deref() == Some(run) {
            Some(&turns.builtin)
        } else {
            turns.runs.iter().find(|(id, _)| id == run).map(|(_, turn)| turn)
        };
        turn.filter(|turn| !turn.writers.is_empty()).cloned()
    }

    /// Run `run` was undone by `writer`'s step (`label`): its own writers
    /// are retired and its Redo undoes that step.
    pub fn turn_undone(
        &self,
        project: &str,
        document: u64,
        run: &str,
        writer: pm_kernel::Writer,
        label: &str,
    ) {
        let mut recent = self.recent_turn.lock().unwrap();
        let Some(turns) = recent.get_mut(project).filter(|t| t.document == document) else {
            return;
        };
        let own = turns.writers_of(run);
        let depth = self.kernel.published(project).map(|p| p.history.applied);
        let step = format!("Undo Agent · {label}");
        turns.push_frame(run, own, Frame { writers: vec![(writer, label.into())], applied: false, depth, step });
        if turns.builtin_run.as_deref() == Some(run) {
            turns.builtin.writers.clear();
        }
        for (id, turn) in &mut turns.runs {
            if id == run {
                turn.writers.clear();
            }
        }
        turns.undone.retain(|(id, _, _)| id != run);
        turns.undone.push((run.into(), writer, label.into()));
        let over = turns.undone.len().saturating_sub(KEPT_RUNS);
        turns.undone.drain(..over);
    }

    /// The Undo step that took run `run` back, while its Redo can undo it.
    pub fn run_undone(
        &self,
        project: &str,
        document: u64,
        run: &str,
    ) -> Option<(pm_kernel::Writer, String)> {
        let recent = self.recent_turn.lock().unwrap();
        let turns = recent.get(project).filter(|turns| turns.document == document)?;
        turns
            .undone
            .iter()
            .find(|(id, _, _)| id == run)
            .map(|(_, writer, label)| (*writer, label.clone()))
    }

    /// The steps that decide how run `run` stands, newest first: each
    /// step's writers and whether the run's edits are in the project while
    /// it holds. A run its card never took back has one, its own edits.
    pub fn run_frames(&self, project: &str, document: u64, run: &str) -> Vec<RunFrame> {
        let recent = self.recent_turn.lock().unwrap();
        let Some(turns) = recent.get(project).filter(|turns| turns.document == document) else {
            return vec![];
        };
        let view = |frame: &Frame| RunFrame {
            writers: frame.writers.iter().map(|(w, _)| *w).collect(),
            applied: frame.applied,
            depth: frame.depth,
            label: frame.step.clone(),
        };
        match turns.frames.iter().find(|(id, _)| id == run) {
            Some((_, frames)) => frames.iter().rev().map(view).collect(),
            None => {
                let own = turns.writers_of(run);
                if own.is_empty() {
                    return vec![];
                }
                let depth = turns.depths.iter().find(|(id, _)| id == run).map(|(_, d)| *d);
                vec![view(&Frame { writers: own, applied: true, depth, step: String::new() })]
            }
        }
    }

    /// How deep history was when run `run` ended, for its card to follow
    /// ordinary Undo and Redo past its steps.
    pub fn note_run_depth(&self, project: &str, document: u64, run: &str, depth: usize) {
        let mut recent = self.recent_turn.lock().unwrap();
        let Some(turns) = recent.get_mut(project).filter(|t| t.document == document) else {
            return;
        };
        turns.depths.retain(|(id, _)| id != run);
        turns.depths.push((run.into(), depth));
        let over = turns.depths.len().saturating_sub(KEPT_RUNS);
        turns.depths.drain(..over);
    }

    /// Run `run` stands as its frame `at` (newest first, from
    /// [`Self::run_frames`]) says, the newest whose step still holds: its
    /// card's Undo then takes that frame's step back, or its Redo undoes it.
    /// `None`: no step of it holds (ordinary Undo took its edits back),
    /// and nothing changes.
    pub fn settle_run(&self, project: &str, document: u64, run: &str, at: Option<usize>) {
        let Some(at) = at else { return };
        let mut recent = self.recent_turn.lock().unwrap();
        let Some(turns) = recent.get_mut(project).filter(|t| t.document == document) else {
            return;
        };
        let frame = match turns.frames.iter().find(|(id, _)| id == run) {
            Some((_, frames)) => frames.iter().rev().nth(at).cloned(),
            None => None,
        };
        let Some(frame) = frame else { return };
        turns.undone.retain(|(id, _, _)| id != run);
        if frame.applied {
            turns.set_writers(run, frame.writers);
        } else {
            turns.set_writers(run, vec![]);
            if let Some((writer, label)) = frame.writers.first().cloned() {
                turns.undone.push((run.into(), writer, label));
            }
        }
    }

    /// Run `run` was redone by `writer`'s step: that writer now holds its
    /// edits (the run's next Undo takes them back) and its Undo step is retired.
    pub fn turn_redone(
        &self,
        project: &str,
        document: u64,
        run: &str,
        writer: pm_kernel::Writer,
        label: &str,
    ) {
        let mut recent = self.recent_turn.lock().unwrap();
        let Some(turns) = recent.get_mut(project).filter(|t| t.document == document) else {
            return;
        };
        let own = turns.writers_of(run);
        let depth = self.kernel.published(project).map(|p| p.history.applied);
        let step = format!("Redo Agent · {label}");
        turns.push_frame(run, own, Frame { writers: vec![(writer, label.into())], applied: true, depth, step });
        turns.undone.retain(|(id, _, _)| id != run);
        let entry = (writer, label.to_owned());
        if turns.builtin_run.as_deref() == Some(run) {
            turns.builtin.writers = vec![entry];
        } else if let Some((_, turn)) = turns.runs.iter_mut().find(|(id, _)| id == run) {
            turn.writers = vec![entry];
        } else {
            turns.runs.push((run.into(), RecentTurn { writers: vec![entry] }));
        }
    }
    /// Pause gates the next tool admission on the MCP worker, never a
    /// transaction in progress or the UI thread.
    pub fn is_paused(&self, project: &str) -> bool {
        self.paused.lock().unwrap().contains(project)
    }
    pub fn is_held(&self, project: &str) -> bool {
        self.held.lock().unwrap().contains(project)
    }
    pub fn toggle_pause(&self, project: &str) -> bool {
        let mut paused = self.paused.lock().unwrap();
        let active = if paused.remove(project) {
            false
        } else {
            paused.insert(project.into());
            true
        };
        self.pause_changed.notify_all();
        active
    }
    pub fn resume_project(&self, project: &str) {
        self.paused.lock().unwrap().remove(project);
        self.pause_changed.notify_all();
    }
    pub fn wait_if_paused(&self, project: &str, mut running: impl FnMut() -> bool) -> bool {
        loop {
            // Panel Stop revokes admission without going through the toolbar.
            // Check it outside the pause lock and wake only this MCP worker.
            if self.closing.load(Ordering::Acquire) || !running() {
                return false;
            }
            let paused = self.paused.lock().unwrap();
            if !paused.contains(project) {
                return true;
            }
            drop(
                self.pause_changed
                    .wait_timeout(paused, std::time::Duration::from_millis(100))
                    .unwrap(),
            );
        }
    }
    /// Presence is view-only. Hidden projects discard events; returning to a
    /// tab never replays an old sketch. Wake the window without changing focus.
    pub fn publish_presence(&self, event: crate::presence::Presence) {
        match event.kind {
            crate::presence::Kind::Held => {
                self.held.lock().unwrap().insert(event.project.clone());
            }
            crate::presence::Kind::Landed
            | crate::presence::Kind::Dropped
            | crate::presence::Kind::RunEnd => {
                self.held.lock().unwrap().remove(&event.project);
            }
            _ => {}
        }
        let tx = {
            let windows = self.windows.lock().unwrap();
            windows
                .showing(&event.project)
                .and_then(|(id, _)| windows.slots.get(&id)?.changed.clone())
        };
        let Some(tx) = tx else {
            return;
        };
        let mut presence = self.presence.lock().unwrap();
        let queue = presence.entry(event.project.clone()).or_default();
        if let Some(old) = queue.iter_mut().find(|p| {
            p.layer == event.layer && p.kind == event.kind && p.property == event.property
        }) {
            *old = event;
        } else {
            if queue.len() == 6 {
                queue.pop_front();
            }
            queue.push_back(event);
        }
        drop(presence);
        let _ = tx.try_send(());
    }
    /// A held write replaced values the person changed while it waited:
    /// the project's window tells them and offers Undo.
    pub fn publish_overwrite(&self, overwrite: crate::overwrite::Overwrite) {
        let project = overwrite.project.clone();
        {
            let mut overwrites = self.overwrites.lock().unwrap();
            let queue = overwrites.entry(project.clone()).or_default();
            if queue.len() == 16 {
                queue.remove(0);
            }
            queue.push(overwrite);
        }
        let tx = {
            let windows = self.windows.lock().unwrap();
            windows
                .showing(&project)
                .and_then(|(id, _)| windows.slots.get(&id)?.changed.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.try_send(());
        }
    }
    pub fn take_overwrites(&self, project: &str) -> Vec<crate::overwrite::Overwrite> {
        self.overwrites
            .lock()
            .unwrap()
            .remove(project)
            .unwrap_or_default()
    }
    pub fn take_presence(&self, project: &str) -> Vec<crate::presence::Presence> {
        self.presence
            .lock()
            .unwrap()
            .remove(project)
            .map(|q| q.into_iter().collect())
            .unwrap_or_default()
    }
    /// An editor window opened. The receiver wakes when MCP changes its project.
    /// A project MCP opened while there was no window waits for this one.
    pub fn attach_window(&self, window: u64) -> async_channel::Receiver<()> {
        assert_ne!(window, WINDOWLESS, "window ids start at 1");
        let (tx, rx) = async_channel::bounded(1);
        let mut windows = self.windows.lock().unwrap();
        let early = windows.slots.get_mut(&WINDOWLESS);
        let placed: std::collections::VecDeque<_> = early
            .map(|s| std::mem::take(&mut s.placed).into_iter().chain(s.shown.take()))
            .into_iter()
            .flatten()
            .filter(|s| self.is_open(s))
            .collect();
        if !placed.is_empty() {
            let _ = tx.try_send(());
        }
        windows.slots.insert(
            window,
            Slot {
                placed,
                changed: Some(tx),
                ..Slot::default()
            },
        );
        windows.active.get_or_insert(window);
        rx
    }
    /// `window` is due to reopen the project it showed at the last quit: it
    /// takes none of MCP's until it is ready (`window_ready`).
    pub fn window_restoring(&self, window: u64) {
        if let Some(slot) = self.windows.lock().unwrap().slots.get_mut(&window) {
            slot.restoring = true;
        }
    }
    pub fn is_restoring(&self, window: u64) -> bool {
        let windows = self.windows.lock().unwrap();
        windows.slots.get(&window).is_some_and(|s| s.restoring)
    }
    /// `window` is done opening its own project, or has none to open. It is
    /// told of the projects that wait for it, and takes on those waiting for
    /// windows that still have theirs to reopen.
    pub fn window_ready(&self, window: u64) {
        let mut windows = self.windows.lock().unwrap();
        let was = windows.meant();
        let Some(slot) = windows.slots.get_mut(&window) else {
            return;
        };
        slot.restoring = false;
        let waiting = windows
            .slots
            .values_mut()
            .filter(|s| s.restoring)
            .flat_map(|s| std::mem::take(&mut s.placed))
            .collect();
        windows.wait_in(window, waiting, was);
    }
    /// `window` could not reopen its project and closes: what waits for it
    /// waits for another.
    pub fn window_leaving(&self, window: u64) {
        let mut windows = self.windows.lock().unwrap();
        let was = windows.meant();
        let Some(mut slot) = windows.slots.remove(&window) else {
            return;
        };
        slot.restoring = true;
        let waiting = std::mem::take(&mut slot.placed);
        // Any window but this one.
        let target = windows.open_target();
        windows.slots.insert(window, slot);
        windows.wait_in(target, waiting, was);
    }
    /// `window` is due to show `project`, which MCP opened first: if it still
    /// waits for a window, it waits for this one, ahead of the others.
    pub fn claim_waiting(&self, window: u64, project: &str) -> bool {
        let mut windows = self.windows.lock().unwrap();
        if !windows.slots.contains_key(&window) {
            return false;
        }
        let was = windows.meant();
        let found = windows.slots.values_mut().find_map(|slot| {
            let at = slot.placed.iter().position(|s| s.project == project)?;
            slot.placed.remove(at)
        });
        let Some(session) = found else {
            return false;
        };
        let slot = windows.slots.get_mut(&window).expect("window slot");
        let mut waiting = std::mem::take(&mut slot.placed);
        waiting.push_front(session);
        windows.wait_in(window, waiting, was);
        true
    }
    /// An editor window closed; its project is no longer anyone's. Those that
    /// waited for it wait for another window, or for the next to open.
    pub fn detach_window(&self, window: u64) {
        let mut windows = self.windows.lock().unwrap();
        let was = windows.meant();
        let slot = windows.slots.remove(&window);
        if windows.active == Some(window) {
            windows.active = None;
        }
        if let Some(mut slot) = slot {
            if let Some(session) = &slot.shown {
                self.resume_project(&session.project);
            }
            slot.placed.retain(|s| self.is_open(s));
            if !slot.placed.is_empty() {
                let target = windows.open_target();
                windows.wait_in(target, slot.placed, was);
            }
        }
    }
    /// The key editor window changed: MCP acts there from now on.
    pub fn activate_window(&self, window: u64) {
        let mut windows = self.windows.lock().unwrap();
        if windows.slots.contains_key(&window) {
            windows.active = Some(window);
            windows.leading = None;
        }
    }
    /// What a window shows, as it reports it. Never notifies anyone: a window's
    /// project is its own, and other windows don't follow it.
    pub fn bind_window(&self, window: u64, session: Option<SessionHandle>) {
        let mut windows = self.windows.lock().unwrap();
        if !windows.slots.contains_key(&window) {
            return;
        }
        // The window a moving project was waiting for shows it now.
        if let Some(session) = &session {
            windows.moving.retain(|s| s != session);
            if windows.leading.as_ref() == Some(session) {
                windows.leading = None;
                windows.active = Some(window);
            }
        }
        windows.slots.get_mut(&window).expect("window slot").shown = session;
    }
    /// What `window` shows, or MCP placed there for it to show.
    pub fn window_session(&self, window: u64) -> Option<SessionHandle> {
        self.windows
            .lock()
            .unwrap()
            .slots
            .get(&window)
            .and_then(|s| s.session().cloned())
    }
    /// The next project MCP placed in `window`, oldest first, past any that
    /// closed since. The window is told again while more wait.
    fn take_placed(&self, windows: &mut Windows, window: u64) -> Option<SessionHandle> {
        let slot = windows.slots.get_mut(&window)?;
        let placed = loop {
            let next = slot.placed.pop_front()?;
            if self.is_open(&next) && slot.shown.as_ref() != Some(&next) {
                break next;
            }
        };
        if !slot.placed.is_empty()
            && let Some(tx) = &slot.changed
        {
            let _ = tx.try_send(());
        }
        Some(placed)
    }
    /// The empty window takes the project MCP placed for it, before showing it.
    pub fn claim_placed(&self, window: u64) -> Option<SessionHandle> {
        let mut windows = self.windows.lock().unwrap();
        let placed = self.take_placed(&mut windows, window)?;
        windows.slots.get_mut(&window)?.shown = Some(placed.clone());
        Some(placed)
    }
    /// `window` shows a project of its own: the one MCP placed there opens in
    /// another window, and this one keeps what it shows. Tools find the project
    /// on its way too, in one step: a create_project saves it meanwhile. None
    /// when there is nothing to open (nothing placed, or it closed since).
    pub fn hand_over(&self, window: u64) -> Option<SessionHandle> {
        let mut windows = self.windows.lock().unwrap();
        let placed = self.take_placed(&mut windows, window)?;
        windows.moving.retain(|s| self.is_open(s));
        windows.moving.push(placed.clone());
        // One placed after it is still MCP's (`Slot::session`).
        // So is one it was asked for since (`bring_forward`).
        if windows.target() == window
            && windows.slots[&window].placed.is_empty()
            && !windows.leading.as_ref().is_some_and(|s| self.is_open(s))
        {
            windows.leading = Some(placed.clone());
        }
        Some(placed)
    }
    /// Whether the kernel still has this very session open.
    fn is_open(&self, session: &SessionHandle) -> bool {
        self.kernel
            .published(&session.project)
            .is_some_and(|p| p.session.as_ref().map(|m| &m.handle) == Some(session))
    }
    /// A project that is open already becomes MCP's, in the window that shows
    /// it or on its way to one. False when it has to be opened.
    fn bring_forward(&self, project: &str) -> bool {
        let mut windows = self.windows.lock().unwrap();
        if let Some((window, session)) =
            windows.showing(project).filter(|(w, _)| *w != WINDOWLESS)
        {
            windows.active = Some(window);
            let front = windows.slots[&window].session() == Some(&session);
            windows.leading = (!front).then_some(session);
            return true;
        }
        let moving = windows.moving.iter().find(|s| s.project == project && self.is_open(s));
        let Some(moving) = moving.cloned() else {
            return false;
        };
        windows.leading = Some(moving);
        true
    }
    /// The window showing `project`, if one does.
    pub fn window_of(&self, project: &str) -> Option<u64> {
        let windows = self.windows.lock().unwrap();
        windows
            .showing(project)
            .map(|(w, _)| w)
            .filter(|w| *w != WINDOWLESS)
    }
    /// The session of `project` in whichever window shows it, or is opening to.
    pub fn session_of(&self, project: &str) -> Option<SessionHandle> {
        let windows = self.windows.lock().unwrap();
        windows.showing(project).map(|(_, s)| s).or_else(|| {
            let mut moving = windows.moving.iter();
            moving.find(|s| s.project == project && self.is_open(s)).cloned()
        })
    }
    pub fn try_operation(&self) -> Option<Operation> {
        self.operations
            .compare_exchange(0, EXCLUSIVE_OPERATION, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| {
                *self.turn.lock().unwrap() = None;
                Operation {
                    counter: self.operations.clone(),
                    exclusive: true,
                }
            })
    }
    /// Asks for the exclusive fence's next free moment: for `hold`, shared
    /// operations that have not started wait (an agent's calls retry for
    /// longer than that), while those running finish. Without it an agent
    /// calling back to back never leaves the fence free.
    pub fn request_turn(&self, hold: std::time::Duration) {
        *self.turn.lock().unwrap() = Some(std::time::Instant::now() + hold);
    }
    /// Shared fence for non-transition MCP tools (reads, panel inspection,
    /// captures, extension publishes). Unlimited shared callers can run
    /// concurrently, while exclusive session transitions (open/close/import)
    /// still fence them out cleanly.
    pub fn try_shared_operation(&self) -> Option<Operation> {
        if self.turn.lock().unwrap().is_some_and(|until| std::time::Instant::now() < until) {
            return None;
        }
        let mut current = self.operations.load(Ordering::Acquire);
        loop {
            if current < 0 {
                return None;
            }
            match self.operations.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Operation {
                        counter: self.operations.clone(),
                        exclusive: false,
                    });
                }
                Err(next) => current = next,
            }
        }
    }
    /// Names the tool holding the exclusive fence it just took.
    pub fn exclusive_for(&self, tool: &str) {
        *self.exclusive_by.lock().unwrap() = Some((tool.to_owned(), std::time::Instant::now()));
    }
    /// Whether any session transition or active fenced operation holds the fence now.
    pub fn operation_in_progress(&self) -> bool {
        self.operations.load(Ordering::Acquire) != 0
    }
    /// Whether an open is currently paused waiting on a human recovery choice.
    pub fn is_awaiting_recovery(&self) -> bool {
        self.deciding.lock().unwrap().is_some()
    }
    /// While `project`'s open waits on a recovery choice in the window, tools
    /// say so instead of reporting a bare operation in progress.
    pub fn awaiting_recovery(&self, project: Option<String>) {
        *self.deciding.lock().unwrap() = project;
    }
    /// Marks `window` (and optionally its library/file `project_id`) as awaiting
    /// a human recovery or extension consent choice, without blocking unrelated
    /// editor windows or projects.
    pub fn mark_window_recovering(
        &self,
        window: u64,
        project: Option<String>,
        name: String,
    ) {
        let mut windows = self.windows.lock().unwrap();
        if let Some(slot) = windows.slots.get_mut(&window) {
            slot.recovering = Some(RecoveringWindow { project, name });
        }
    }
    /// Clears `window`'s pending recovery marker after the kernel acknowledges
    /// the user's decision or cancellation.
    pub fn clear_window_recovering(&self, window: u64) {
        let mut windows = self.windows.lock().unwrap();
        if let Some(slot) = windows.slots.get_mut(&window) {
            slot.recovering = None;
        }
    }
    /// The window whose question about `project` is still to be answered.
    pub fn window_recovering(&self, project: &str) -> Option<u64> {
        let windows = self.windows.lock().unwrap();
        let asks = |slot: &Slot| slot.recovering.as_ref().is_some_and(|r| r.project.as_deref() == Some(project));
        windows.slots.iter().find(|(_, slot)| asks(slot)).map(|(window, _)| *window)
    }
    /// Returns the recovery conflict error if `project` (or, when `None`, the
    /// active target window) is currently waiting on a human recovery decision.
    /// Unrelated open projects/windows return `None` so independent workspaces
    /// remain usable while the affected project stays strictly guarded.
    pub fn recovering_error_for(&self, project: Option<&str>) -> Option<Error> {
        let windows = self.windows.lock().unwrap();
        if let Some(pid) = project {
            if let Some(rec) = windows.slots.values().find_map(|slot| {
                slot.recovering
                    .as_ref()
                    .filter(|r| r.project.as_deref() == Some(pid))
            }) {
                return Some(Self::recovery_conflict_error(&rec.name));
            }
            return None;
        }
        let target = windows.target();
        windows
            .slots
            .get(&target)
            .and_then(|slot| slot.recovering.as_ref())
            .map(|rec| Self::recovery_conflict_error(&rec.name))
    }
    fn recovery_conflict_error(project: &str) -> Error {
        Error::conflict(format!(
            "“{project}” has unsaved work from a session that ended unexpectedly. \
             Powermove is waiting for someone to choose what to do with it in its \
             window, and nothing has changed yet. list_projects and the Store tools \
             still work. Ask them to choose, then try again."
        ))
    }
    /// The reply to a tool the open's fence turned away.
    pub fn fenced(&self) -> Error {
        match self.deciding.lock().unwrap().as_deref() {
            Some(project) => Self::recovery_conflict_error(project),
            None => {
                // Say what holds it (w237: finish_session was turned away
                // twice by a save another call was writing, unsaid).
                let by = (self.operations.load(Ordering::Acquire) == EXCLUSIVE_OPERATION)
                    .then(|| self.exclusive_by.lock().unwrap().clone())
                    .flatten();
                match by {
                    Some((tool, since)) => Error::conflict(format!(
                        "A project operation is in progress: {tool}, running for {:.0} s. Retry when it finishes.",
                        since.elapsed().as_secs_f64()
                    )),
                    None => Error::conflict("A project operation is in progress. Inspect and retry."),
                }
            }
        }
    }
    /// The project MCP means by default: the key window's.
    pub fn current(&self) -> Option<SessionHandle> {
        let windows = self.windows.lock().unwrap();
        if let Some(leading) = windows.leading.as_ref().filter(|s| self.is_open(s)) {
            return Some(leading.clone());
        }
        windows
            .slots
            .get(&windows.target())
            .and_then(|s| s.session().cloned())
    }
    /// MCP places `session` in its window (see `open_target`), which then shows
    /// it and becomes MCP's; one the window hasn't taken yet keeps its turn.
    /// Returns a windowless host's previous project, which nobody shows now.
    fn place(&self, session: SessionHandle) -> Option<SessionHandle> {
        let mut windows = self.windows.lock().unwrap();
        let target = windows.open_target();
        if target != WINDOWLESS {
            windows.active = Some(target);
            windows.leading = None;
        }
        let slot = windows.slots.get_mut(&target).expect("target slot");
        let displaced = if target == WINDOWLESS {
            slot.shown.replace(session.clone())
        } else {
            slot.placed.push_back(session.clone());
            None
        };
        if let Some(tx) = &slot.changed {
            let _ = tx.try_send(());
        }
        displaced.filter(|old| {
            old != &session && windows.showing(&old.project).is_none_or(|(_, s)| &s != old)
        })
    }
    pub fn shell(&self, call: ShellCall) -> Result<ShellReply> {
        self.kernel
            .shell(call)
            .wait()
            .ok_or_else(stopped)?
            .map_err(Error::kernel)
    }
    /// MCP open_project/create_project. A project a window already shows stays
    /// there and that window becomes MCP's. Otherwise it opens in an empty
    /// window, else the key window keeps its own project and hands this one
    /// over to a window it opens: MCP never closes a window's project.
    pub fn open(&self, id: String, source: SessionSource) -> Result<Value> {
        if let Some(err) = self.recovering_error_for(Some(&id)) {
            return Err(err);
        }
        if self.bring_forward(&id) {
            let p = self.kernel.published(&id).ok_or_else(stopped)?;
            return Ok(with_extensions(
                identity(&p),
                &self.project_extensions(p.snapshot.doc_id).report,
            ));
        }
        let reply = self.shell(ShellCall::PrepareOpen {
            id: id.clone(),
            source,
            electron_profile: None,
        })?;
        self.finish_open(&id, reply)
    }
    pub fn pending_recoveries(&self) -> Value {
        self.pending_opens.lock().unwrap().list()
    }
    /// See [`crate::recovery::PendingOpens::resolve`].
    pub fn pending_choice(&self, id: &str, choice: &Value) -> Option<Value> {
        self.pending_opens.lock().unwrap().resolve(id, choice)
    }
    pub fn decide_recovery(&self, id: &str, choice: &Value) -> Result<Value> {
        let (ticket, decision) = self.pending_opens.lock().unwrap().take(id, choice)?;
        let reply = self.shell(ShellCall::DecideRecovery { ticket, decision })?;
        self.finish_open(id, reply)
    }
    fn finish_open(&self, id: &str, reply: ShellReply) -> Result<Value> {
        if let ShellReply::RecoveryRequired { ticket, recovery } = reply {
            let work = pm_kernel::journal::pending_work(&self.profile.join("journals").join(id));
            return Ok(self
                .pending_opens
                .lock()
                .unwrap()
                .required(id, ticket, recovery, work));
        }
        let ShellReply::Opened {
            session,
            decision: pm_kernel::locks::OpenDecision::Writable,
            info,
            ..
        } = reply
        else {
            return Err(Error::kernel(reply));
        };
        let (report, excluded) =
            crate::project_extensions::open_report(&info.extension_bundle, &self.profile);
        if report.as_object().is_some_and(|report| !report.is_empty())
            && let Some(published) = self.kernel.published(&session.project)
        {
            self.set_project_extensions(
                published.snapshot.doc_id,
                ProjectExtensions {
                    root: None,
                    excluded,
                    report: report.clone(),
                },
            );
        }
        let old = self.place(session.clone());
        // MCP closes only what no window shows (see `place`).
        if let Some(old) = old.filter(|s| self.is_open(s)) {
            match self.shell(ShellCall::Close(old.clone())) {
                Ok(ShellReply::Closed {
                    recovery_copy: None,
                }) => {}
                other => {
                    // Do not strand the newly opened project if replacing the old one fails.
                    self.bind_window(WINDOWLESS, Some(old));
                    let _ = self.shell(ShellCall::DeferClose(session));
                    return Err(Error::kernel(other));
                }
            }
        }
        let p = self
            .kernel
            .published(&session.project)
            .ok_or_else(stopped)?;
        Ok(with_extensions(identity(&p), &report))
    }
    pub fn project_extensions(&self, document: u64) -> ProjectExtensions {
        self.extension_state
            .lock()
            .unwrap()
            .get(&document)
            .cloned()
            .unwrap_or_default()
    }
    pub fn set_project_extensions(&self, document: u64, extensions: ProjectExtensions) {
        self.extension_state
            .lock()
            .unwrap()
            .insert(document, extensions);
    }
    pub fn extension_exclusions(&self, document: u64) -> std::collections::BTreeSet<String> {
        self.project_extensions(document).excluded
    }
    /// EOF from a headless owner closes library projects durably. Unsaved
    /// named files keep their journal, like a deferred close in the app.
    /// A proxy disconnect must never call this on a windowed host.
    pub fn close_headless(&self) -> Result<()> {
        let current = {
            let windows = self.windows.lock().unwrap();
            if windows.slots.keys().any(|w| *w != WINDOWLESS) {
                return Err(Error::invalid(
                    "Cannot close a headless host with editor windows",
                ));
            }
            windows
                .slots
                .get(&WINDOWLESS)
                .and_then(|s| s.session())
                .cloned()
        };
        if let Some(session) = current {
            let p = self
                .kernel
                .published(&session.project)
                .ok_or_else(stopped)?;
            // A library project carrying its source's path (recovered or
            // brought in) closes into the library: deferring left its work
            // to recovery after every headless exit (w223).
            let own_file = !matches!(
                p.session.as_ref().map(|s| &s.destination),
                Some(pm_kernel::session::SessionDestination::Library(_))
            );
            let call = if own_file && p.path.is_some() && p.dirty {
                ShellCall::DeferClose(session)
            } else {
                ShellCall::Close(session)
            };
            match self.shell(call)? {
                ShellReply::Closed {
                    recovery_copy: None,
                } => self.bind_window(WINDOWLESS, None),
                other => return Err(Error::kernel(other)),
            }
        }
        self.shell(ShellCall::ReleaseLibrary)?;
        Ok(())
    }
    /// Save a project whose document has a named working file, in place.
    pub(crate) fn save_document(&self, session: SessionHandle, document: u64) -> Result<()> {
        let save = self
            .kernel
            .prepare_document_save(session, document)
            .wait()
            .ok_or_else(stopped)?
            .map_err(Error::kernel)?;
        let reply = self
            .kernel
            .finish_save(save.run())
            .wait()
            .ok_or_else(stopped)?
            .map_err(Error::kernel)?;
        match reply {
            ShellReply::Saved {
                recovery_copy: None,
                ..
            } => Ok(()),
            other => Err(Error::kernel(other)),
        }
    }
    pub fn save(&self, session: SessionHandle, path: Option<PathBuf>) -> Result<Value> {
        let p = self
            .kernel
            .published(&session.project)
            .ok_or_else(stopped)?;
        // A library project saves into the library even when it carries a
        // path (a recovered or brought-in project keeps its source's): only
        // a file destination saves in place, as Cmd-S decides.
        let file = path.is_some()
            || p.session.as_ref().is_some_and(|s| {
                matches!(
                    s.destination,
                    pm_kernel::session::SessionDestination::File(_)
                )
            });
        let reply = if file {
            let save = self
                .kernel
                .prepare_save(session, path)
                .wait()
                .ok_or_else(stopped)?
                .map_err(Error::kernel)?;
            self.kernel
                .finish_save(save.run())
                .wait()
                .ok_or_else(stopped)?
                .map_err(Error::kernel)?
        } else {
            self.shell(ShellCall::Save(session))?
        };
        match reply {
            ShellReply::Saved {
                session,
                recovery_copy: None,
                ..
            } => {
                let p = self
                    .kernel
                    .published(&session.project)
                    .ok_or_else(stopped)?;
                Ok(json!({"projectId":session.project,"path":p.path}))
            }
            other => Err(Error::kernel(other)),
        }
    }
}
/// The kernel dropped the call's answer: an internal error interrupted it
/// (contained, in the Error Log; its project stops), or the app is quitting.
pub(crate) fn stopped() -> Error {
    Error {
        code: "kernel_error".into(),
        message: "The app kernel didn’t answer: an internal error interrupted this call (see the \
                  Error Log), or the app is quitting."
            .into(),
        backing: Some("pm-kernel".into()),
    }
}
fn with_extensions(mut identity: Value, report: &Value) -> Value {
    if let Some(fields) = report.as_object() {
        identity.as_object_mut().unwrap().extend(fields.clone());
    }
    identity
}

fn identity(p: &Published) -> Value {
    let name = p
        .snapshot
        .root()
        .and_then(|root| root.get("name"))
        .and_then(|node| match node.kind() {
            pm_model::NodeKind::String(text) => text.as_str(),
            _ => None,
        });
    json!({"projectId":p.project,"name":name})
}

/// The projects the export service reads and writes: the app's own.
impl pm_exports::Projects for Host {
    fn published(&self, project: &str) -> Option<Arc<Published>> {
        self.kernel.published(project)
    }
    fn write_file(&self, project: &str, document: u64, path: &std::path::Path) -> Result<Value> {
        let session = self
            .session_of(project)
            .ok_or_else(|| Error::invalid("No shell session"))?;
        let plan = self
            .kernel
            .prepare_export(session, document, path.to_owned())
            .wait()
            .ok_or_else(stopped)?
            .map_err(Error::kernel)?;
        let scope = self.project_extensions(plan.doc_id);
        let of = self.kernel.published(project).and_then(|published| published.file_project.clone());
        let of = of.as_deref().unwrap_or(project);
        crate::automation::write_project_file(plan, project, of, path, &self.kernel.state(), &self.profile, &scope)
    }
    fn check(&self, options: &Value) -> Result<()> {
        crate::catalog::validate("export_video", options)
    }
}
