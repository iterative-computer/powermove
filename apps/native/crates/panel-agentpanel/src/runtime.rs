//! Concrete process-to-panel bridge for the application's serial storage worker.
//! Uses real pm-agents handles, bounded queues and durable panel publication.
//! Shell registration, workspace staging and consent remain host-owned.
use crate::{
    Error, Result,
    model::{ComposerSubmission, Effect, EffectKind, Panel, Target},
};
use pm_agents::{
    Event, RunResult,
    context::Told,
    history::Receipt,
    persistence::Store,
    transport::{Action, Handle},
};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError, TrySendError};

type ContinueRun = Box<dyn FnOnce() -> Result<Handle> + Send>;

struct PendingAction {
    effect: Option<u64>,
    restart: Option<ContinueRun>,
    composer: Option<Effect>,
    /// A composer direction going in live, as it was sent.
    direction: Option<Told>,
    /// A host direction going in live (`steer`).
    directed: Option<Directed>,
    pending: Receiver<bool>,
    result: Option<bool>,
}
/// A direction the host sent a running turn (`steer`): its effect and
/// message, what was sent, and the composer directions the run had taken
/// live, which its restart request carried from then on (`Running::live`).
struct Directed {
    effect: u64,
    message: Option<String>,
    told: Told,
    carried: Vec<(String, Vec<String>)>,
}
/// A batch of host directions that settled: nothing for the run was in
/// flight any more (`ProviderRuns::take_settled_directions`).
#[derive(Debug, PartialEq)]
pub struct SettledDirections {
    pub run: String,
    /// The directions in it the person was told to send again: the run took
    /// none of them, and no restart carried them (`Running::forget`).
    pub forgotten: Vec<u64>,
    /// Whether a refusal in it restarted the run in a new process, which
    /// carries every direction the batch held.
    pub restarted: bool,
}
struct Running {
    target: Target,
    original: String,
    /// The turn's attachments and directions so far, each with the effect
    /// that brought it: one is taken back by its effect, never by its words,
    /// which another direction may repeat.
    attachments: Vec<(u64, serde_json::Value)>,
    directions: Vec<(u64, String)>,
    /// Directions from the composer that went in live since the host last
    /// restarted or steered the run (`steer`), as they were sent: the
    /// request the host holds for the turn doesn't carry them.
    live: Vec<(String, Vec<String>)>,
    /// Host directions the run answered while others were in flight, with
    /// whether it took each. Once none is in flight, a refusal among them
    /// restarts the run, or is forgotten and told (`Running::forget`).
    batch: Vec<(Directed, bool)>,
    handle: Handle,
    sequence: u64,
    pending: Option<Event>,
    actions: VecDeque<PendingAction>,
    /// Keep the submitted draft until the provider replies or refuses it.
    start_submission: Option<(Option<String>, ComposerSubmission)>,
    /// The run settled. Its process only has late cleanup left to report.
    finished: bool,
    /// The run delegated or watched: its turn's completion waits for the
    /// host (main's after-turn barrier) instead of settling the run.
    orchestrated: bool,
    /// A finished turn the host hasn't released or continued. Its process
    /// was shut down; nothing more is read from it.
    held: Option<Event>,
    release: bool,
    /// Host events (task rows, progress) delivered before the provider's.
    injected: VecDeque<Event>,
}
impl Running {
    fn continue_with(&mut self, continuation: ContinueRun) -> Result<()> {
        self.handle = continuation()?;
        self.actions.clear();
        self.batch.clear();
        self.pending = None;
        self.held = None;
        self.release = false;
        Ok(())
    }
    /// A batch whose refusals no restart carried. Each refused direction is
    /// one the person is told to send again: no later continuation or
    /// recovery asks it, and its message reads as not delivered. The host's
    /// copy of the request goes back to before the batch, so what the run
    /// took of it, and the composer directions its restart would have
    /// carried, are live again (`live`), in order. Returns the refused
    /// directions' effects.
    fn forget(&mut self, panel: &mut Panel, now: u64) -> Vec<u64> {
        let Some(run) = self.target.run.clone() else {
            return vec![];
        };
        let mut forgotten = vec![];
        for (directed, took) in std::mem::take(&mut self.batch) {
            self.live.extend(directed.carried);
            if took {
                self.live
                    .push((directed.told.prompt(), directed.told.images));
                continue;
            }
            self.directions
                .retain(|(effect, _)| *effect != directed.effect);
            self.attachments
                .retain(|(effect, _)| *effect != directed.effect);
            panel.host_refused_direction(
                &self.target.thread,
                &run,
                directed.message.as_deref(),
                &directed.told,
                now,
            );
            let _ =
                panel.restore_failed_send(&self.target.thread, directed.message.as_deref(), None);
            forgotten.push(directed.effect);
        }
        forgotten
    }
}
/// What the host may tell the person outside the app (S114): a run was
/// sent, finished, or asked a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Sent {
        thread: String,
    },
    Finished {
        thread: String,
        run: String,
        /// Stopped by the person: never notified.
        stopped: bool,
    },
    Question {
        thread: String,
        run: String,
        item: String,
        text: String,
    },
}
#[derive(Default)]
pub struct ProviderRuns {
    runs: Vec<Running>,
    cursor: usize,
    ended: Vec<(String, RunResult)>,
    settled: Vec<(String, RunResult)>,
    notices: Vec<Notice>,
    finalizing: Vec<String>,
    completion_gate: bool,
    /// Provider sessions the runs reported (run, session id), for the host
    /// to continue in the thread's next run.
    sessions: Vec<(String, String)>,
    /// Project notes each run's own tool calls kept, changed or removed
    /// (run, note ids): its session saw those changes as it made them.
    memory_writes: Vec<(String, std::collections::BTreeSet<String>)>,
    /// Host direction batches that settled, for the host to keep or take
    /// back what it holds of the run's request.
    settled_directions: Vec<SettledDirections>,
}
impl ProviderRuns {
    pub fn len(&self) -> usize {
        self.runs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }
    /// Persist the original prompt/run/settings before starting any provider.
    /// The factory must launch a native worker (e.g. claude_launch::Options::launch
    /// or transport::spawn); it is not called if storage publication fails.
    pub fn start(
        &mut self,
        panel: &mut Panel,
        store: &mut impl Store,
        effect: &Effect,
        now: u64,
        launch: impl FnOnce() -> Result<Handle>,
    ) -> Result<()> {
        self.validate_start(panel, effect)?;
        panel.save(store, now)?;
        let handle = match launch() {
            Ok(handle) => handle,
            Err(error) => {
                let receipt = Receipt {
                    source: effect.target.run.clone().ok_or(Error::Stale)?,
                    sequence: 0,
                    event: Event::Stopped(error.to_string()),
                };
                panel.provider_event(store, &effect.target.thread, &receipt, now)?;
                return Err(error);
            }
        };
        panel.provider_started(effect, now)?;
        self.register_start(effect, handle);
        Ok(())
    }

    /// The normal composer has already published the user's row. Start the
    /// provider before checkpointing that row on the delivery worker.
    pub fn start_admitted(
        &mut self,
        panel: &mut Panel,
        effect: &Effect,
        now: u64,
        launch: impl FnOnce() -> Result<Handle>,
    ) -> Result<()> {
        self.validate_start(panel, effect)?;
        let handle = launch()?;
        panel.provider_started(effect, now)?;
        self.register_start(effect, handle);
        panel.defer_save(now);
        Ok(())
    }

    fn validate_start(&self, panel: &Panel, effect: &Effect) -> Result<()> {
        let EffectKind::Send { steer: false, .. } = &effect.kind else {
            return Err(Error::Invalid("provider start effect"));
        };
        Self::validate(panel, &effect.target)?;
        if self.active() >= 8
            || self.runs.iter().any(|r| {
                !r.finished
                    && r.target.thread == effect.target.thread
                    && r.target.project == effect.target.project
            })
        {
            return Err(Error::Busy);
        }
        Ok(())
    }

    fn register_start(&mut self, effect: &Effect, handle: Handle) {
        self.runs.push(Running {
            target: effect.target.clone(),
            original: match &effect.kind {
                EffectKind::Send { text, .. } => text.clone(),
                _ => unreachable!(),
            },
            attachments: match &effect.kind {
                EffectKind::Send { attachments, .. } => attachments
                    .iter()
                    .map(|attachment| (effect.id, attachment.clone()))
                    .collect(),
                _ => vec![],
            },
            directions: vec![],
            live: vec![],
            batch: vec![],
            handle,
            sequence: 0,
            pending: None,
            actions: VecDeque::new(),
            start_submission: effect.composer_submission().map(|submission| {
                (effect.message_id().map(str::to_owned), submission.clone())
            }),
            finished: false,
            orchestrated: self.completion_gate,
            held: None,
            release: false,
            injected: VecDeque::new(),
        });
        self.notices.push(Notice::Sent {
            thread: effect.target.thread.clone(),
        });
    }
    /// Notices since the last call, oldest first.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }
    /// Provider sessions reported since the last call: (run, session id).
    pub fn take_sessions(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.sessions)
    }
    /// The notes runs' own tool calls changed since the last call: (run, ids).
    pub fn take_memory_writes(&mut self) -> Vec<(String, std::collections::BTreeSet<String>)> {
        std::mem::take(&mut self.memory_writes)
    }
    /// Host direction batches settled since the last call, oldest first.
    pub fn take_settled_directions(&mut self) -> Vec<SettledDirections> {
        std::mem::take(&mut self.settled_directions)
    }
    fn live_mut(&mut self, run: &str) -> Option<&mut Running> {
        self.runs
            .iter_mut()
            .find(|r| !r.finished && r.target.run.as_deref() == Some(run))
    }
    /// The unfinished run's target (its project and thread).
    pub fn live(&self, run: &str) -> Option<&Target> {
        self.runs
            .iter()
            .find(|r| !r.finished && r.target.run.as_deref() == Some(run))
            .map(|r| &r.target)
    }
    /// Hold this run's turn completions for the host (see `take_ended`).
    pub fn orchestrate(&mut self, run: &str) -> bool {
        self.live_mut(run).map(|r| r.orchestrated = true).is_some()
    }
    /// Turns of orchestrated runs that finished since the last call: the host
    /// releases each (`release`) or starts its next turn (`resume`).
    pub fn take_ended(&mut self) -> Vec<(String, RunResult)> {
        std::mem::take(&mut self.ended)
    }
    /// Runs whose result reached the conversation since the last call.
    pub fn take_settled(&mut self) -> Vec<(String, RunResult)> {
        std::mem::take(&mut self.settled)
    }
    pub fn held(&self, run: &str) -> bool {
        self.runs
            .iter()
            .any(|r| r.held.is_some() && r.target.run.as_deref() == Some(run))
    }
    /// Deliver the held completion: the run settles as its last turn said.
    pub fn completion_gate(&mut self) {
        self.completion_gate = true;
    }
    pub fn release(&mut self, run: &str) {
        if !self.completion_gate {
            self.complete(run);
            return;
        }
        if !self.finalizing.iter().any(|id| id == run) {
            self.finalizing.push(run.into());
        }
    }
    pub fn take_finalizing(&mut self) -> Vec<String> {
        std::mem::take(&mut self.finalizing)
    }
    pub fn held_success(&self, run: &str) -> bool {
        self.runs.iter().any(|r| {
            r.target.run.as_deref() == Some(run)
                && matches!(
                    r.held,
                    Some(Event::Completed {
                        result: RunResult::Success { .. },
                        ..
                    })
                )
        })
    }
    /// The final reply of a held successful turn (what the run is about to
    /// settle on), for host completion checks.
    pub fn held_text(&self, run: &str) -> Option<&str> {
        self.runs.iter().find_map(|r| match &r.held {
            Some(Event::Completed {
                result: RunResult::Success { text, .. },
                ..
            }) if r.target.run.as_deref() == Some(run) => Some(text.as_str()),
            _ => None,
        })
    }
    pub fn complete(&mut self, run: &str) {
        if let Some(running) = self.live_mut(run).filter(|r| r.held.is_some()) {
            running.release = true;
        }
    }
    /// Directions the run took from the composer live, as they were sent,
    /// that the request the host holds for its turn doesn't carry: a new
    /// session for the turn needs them.
    pub fn live_directions(&self, run: &str) -> Vec<(String, Vec<String>)> {
        self.runs
            .iter()
            .find(|r| r.target.run.as_deref() == Some(run))
            .map_or_else(Vec::new, |r| r.live.clone())
    }
    /// A held turn the host has settled (`complete`), until its completion
    /// is delivered and saved: its checks are done and its session kept, so
    /// nothing restarts it.
    pub fn releasing(&self, run: &str) -> bool {
        self.runs
            .iter()
            .any(|r| r.target.run.as_deref() == Some(run) && r.release)
    }
    /// The run's next turn (a continuation) runs in a new process. What it
    /// says starts a message of its own: the held completion, which would
    /// have ended the previous one, never arrives.
    pub fn resume(&mut self, run: &str, handle: Handle) -> Result<()> {
        let running = self
            .live_mut(run)
            .filter(|r| r.held.is_some())
            .ok_or(Error::Stale)?;
        running.held = None;
        running.release = false;
        running.handle = handle;
        running.injected.push_back(Event::Trace {
            run: run.into(),
            value: serde_json::json!({"kind":"answer-end"}),
        });
        Ok(())
    }
    /// Queue a host event (task row, progress) on the run's conversation.
    pub fn inject(&mut self, run: &str, event: Event) -> bool {
        self.live_mut(run)
            .map(|r| r.injected.push_back(event))
            .is_some()
    }
    /// Settle an effect the host could not carry out, so the panel never waits
    /// on a process that will not answer. A start that never launched fails its
    /// run in the conversation; a refused Stop or answer is acknowledged as such.
    pub fn refuse(
        &mut self,
        panel: &mut Panel,
        store: &mut impl Store,
        effect: &Effect,
        now: u64,
        error: &Error,
    ) -> Result<()> {
        let restored = panel.refused_composer_send(effect)?;
        match &effect.kind {
            EffectKind::Send { steer: false, .. } => {
                let run = effect.target.run.clone().ok_or(Error::Stale)?;
                if self
                    .runs
                    .iter()
                    .any(|r| r.target.run.as_ref() == Some(&run))
                {
                    return Ok(());
                }
                if effect.has_composer_submission() {
                    return panel.refuse_admitted_run(effect, &error.to_string(), now);
                }
                let receipt = Receipt {
                    source: run,
                    sequence: 0,
                    event: Event::Stopped(error.to_string()),
                };
                let persisted =
                    panel.provider_event(store, &effect.target.thread, &receipt, now)?;
                if restored && !persisted {
                    panel.save(store, now)?;
                }
                Ok(())
            }
            EffectKind::Stop | EffectKind::Answer { .. } => {
                match panel.acknowledge(effect.id, false) {
                    Ok(()) | Err(Error::Stale) => {}
                    Err(other) => return Err(other),
                }
                panel.save(store, now)
            }
            EffectKind::Send { steer: true, .. } => {
                // Its row says it wasn't delivered, one from another thread
                // (`thread_send`) too; the run's reply never does.
                let marked = !restored
                    && effect.message_id().is_some()
                    && panel
                        .restore_failed_send(&effect.target.thread, effect.message_id(), None)
                        .is_ok();
                if restored || marked {
                    panel.save(store, now)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    /// Cancel every unfinished run. Each settles through its usual events;
    /// a turn the host has settled (`releasing`) ends as it finished.
    pub fn cancel_all(&mut self) {
        for running in self.runs.iter_mut().filter(|r| !r.finished && !r.release) {
            if let Some(run) = running.target.run.clone() {
                running.actions.retain(|action| action.restart.is_none());
                if running.held.is_some() {
                    running.held = Some(Event::Completed {
                        run,
                        result: RunResult::failure("The run was stopped.", true),
                    });
                    running.release = true;
                } else {
                    let _ = running.handle.send(Action::Cancel(run));
                }
            }
        }
    }
    /// Every run can take direction, either live or through a continuation.
    pub fn continuation_effect(&self, effect: &Effect) -> Result<Effect> {
        let running = self
            .runs
            .iter()
            .find(|r| !r.finished && r.target == effect.target)
            .ok_or(Error::Stale)?;
        let mut next = effect.clone();
        if let EffectKind::Send { attachments, .. } = &mut next.kind {
            let current = std::mem::take(attachments);
            *attachments = running
                .attachments
                .iter()
                .map(|(_, attachment)| attachment.clone())
                .chain(current)
                .collect();
        }
        Ok(next)
    }
    pub fn continued_request(&self, run: &str, direction: &str) -> Result<String> {
        let running = self
            .runs
            .iter()
            .find(|r| !r.finished && r.target.run.as_deref() == Some(run))
            .ok_or(Error::Stale)?;
        Ok(format!(
            "ORIGINAL REQUEST\n{}\n\nNEW DIRECTION\n{}",
            running.original,
            running
                .directions
                .iter()
                .map(|(_, direction)| direction.as_str())
                .chain(std::iter::once(direction))
                .collect::<Vec<_>>()
                .join("\n\n")
        ) + "\n\nPreserve completed work, re-read the live project state, and finish the original request with the newest direction applied.")
    }
    /// Dispatch staged input and keep a restart available if the process has
    /// already closed its input. The host prepares files exactly as for Send.
    /// True when the turn restarted in a new process: what the host held of
    /// the turn it replaced is dropped.
    pub fn steer(
        &mut self,
        panel: &mut Panel,
        store: &mut impl Store,
        effect: &Effect,
        now: u64,
        told: Told,
        restart: ContinueRun,
    ) -> Result<bool> {
        Self::validate(panel, &effect.target)?;
        let running = self
            .runs
            .iter_mut()
            .find(|r| !r.finished && r.target == effect.target)
            .ok_or(Error::Stale)?;
        if running.actions.len() >= 128
            || running
                .actions
                .front()
                .is_some_and(|action| action.restart.is_none())
        {
            return Err(Error::Busy);
        }
        let (text, attachments) = match &effect.kind {
            EffectKind::Send {
                text, attachments, ..
            } => (text.clone(), attachments.clone()),
            _ => return Err(Error::Invalid("steering effect")),
        };
        let run = effect.target.run.clone().ok_or(Error::Stale)?;
        let thread = &effect.target.thread;
        // Saved before it goes in, its message settled in the same save, so
        // however soon the app stops, the message reads as sent and a
        // recovery asks it. Taken back, its message failed, if it can't go
        // in, or once the person is told to send it again (`Running::forget`).
        let message = effect.message_id();
        if message.is_some() {
            panel.settle_direction(effect, now)?;
        }
        panel.host_accepted_direction(thread, &run, message, &told, now);
        let sent = panel.save(store, now).and_then(|()| {
            if !running.handle.supports_live_steering() || running.held.is_some() {
                return running.continue_with(restart).map(|()| None);
            }
            match running.handle.send_checked(Action::Steer {
                run: run.clone(),
                prompt: told.prompt(),
                images: told.images.clone(),
            }) {
                Ok(pending) => Ok(Some((pending, restart))),
                Err(TrySendError::Full(_)) => Err(Error::Busy),
                Err(TrySendError::Disconnected(_)) => running.continue_with(restart).map(|()| None),
            }
        });
        let waiting = match sent {
            Ok(waiting) => waiting,
            Err(error) => {
                panel.host_refused_direction(thread, &run, message, &told, now);
                let _ = panel.restore_failed_send(thread, message, effect.composer_submission());
                let _ = panel.save(store, now);
                return Err(error);
            }
        };
        let restarted = waiting.is_none();
        if restarted {
            panel.host_settled_directions(thread, &run, now);
        }
        // What the run took live so far, its restart request carries now.
        let carried = std::mem::take(&mut running.live);
        if let Some((pending, restart)) = waiting {
            running.actions.push_back(PendingAction {
                effect: None,
                pending,
                result: None,
                restart: Some(restart),
                composer: None,
                direction: None,
                directed: Some(Directed {
                    effect: effect.id,
                    message: message.map(str::to_owned),
                    told,
                    carried,
                }),
            });
        }
        running
            .attachments
            .extend(attachments.into_iter().map(|attachment| (effect.id, attachment)));
        running.directions.push((effect.id, text));
        self.ended
            .retain(|(run, _)| Some(run) != effect.target.run.as_ref());
        self.finalizing
            .retain(|run| Some(run) != effect.target.run.as_ref());
        Ok(restarted)
    }
    /// A panel direction either reaches the live turn or becomes the next
    /// queued turn. Unlike orchestration, it never restarts the active turn.
    pub fn steer_live(
        &mut self,
        panel: &mut Panel,
        store: &mut impl Store,
        effect: &Effect,
        now: u64,
        told: Told,
    ) -> Result<()> {
        if let Some(run) = effect.target.run.as_deref()
            && self.live_steerable(run)
            && let Some(running) = self
                .runs
                .iter_mut()
                .find(|running| running.target == effect.target)
        {
            // Its parts are saved before it goes in, so however soon the app
            // stops, a recovery asks it and its row reads as sent
            // (`Panel::load`). Taken back if it can't go in or the run
            // refuses it.
            let thread = &effect.target.thread;
            let message = effect.message_id();
            panel.host_accepted_direction(thread, run, message, &told, now);
            let sent = panel.save(store, now).and_then(|()| {
                running
                    .handle
                    .send_checked(Action::Steer {
                        run: run.into(),
                        prompt: told.prompt(),
                        images: told.images.clone(),
                    })
                    .map_err(|_| Error::Busy)
            });
            match sent {
                Ok(pending) => {
                    running.actions.push_back(PendingAction {
                        effect: None,
                        restart: None,
                        composer: Some(effect.clone()),
                        direction: Some(told),
                        directed: None,
                        pending,
                        result: None,
                    });
                    return Ok(());
                }
                Err(_) => panel.host_refused_direction(thread, run, message, &told, now),
            }
        }
        // Queued is saved at once: whoever sent it is told it waits.
        panel.queue_direction(effect, now)?;
        panel.defer_save(now);
        let _ = panel.save(store, now);
        Ok(())
    }
    /// Whether a word for this run reaches its process now: never once the
    /// host has settled the turn (`releasing`), its process shut down.
    pub fn live_steerable(&self, run: &str) -> bool {
        self.runs.iter().any(|running| {
            running.target.run.as_deref() == Some(run)
                && !running.finished
                && running.held.is_none()
                && !running.release
                && running.actions.is_empty()
                && running.handle.supports_live_steering()
        })
    }
    /// Whether a word for this run must restart it: it still runs, on a
    /// harness that reads nothing mid-turn (`codex exec`). Elsewhere a word
    /// goes in live, or waits in the queue while the run can't take it now
    /// (finishing, or a word already on its way).
    pub fn restarts_to_steer(&self, run: &str) -> bool {
        self.runs.iter().any(|running| {
            running.target.run.as_deref() == Some(run)
                && !running.finished
                && !running.handle.supports_live_steering()
        })
    }
    /// Whether this unfinished run can take direction.
    pub fn steerable(&self, run: &str) -> bool {
        self.runs.iter().any(|r| {
            !r.finished && r.target.run.as_deref() == Some(run) && r.handle.supports_steering()
        })
    }
    /// Unfinished runs, which is what the thread lease and the UI care about.
    pub fn active(&self) -> usize {
        self.runs.iter().filter(|r| !r.finished).count()
    }
    fn validate(panel: &Panel, target: &Target) -> Result<()> {
        if panel.project() != target.project
            || target.run.is_none()
            || panel.session(&target.thread)?.run.as_ref().map(|r| &r.id) != target.run.as_ref()
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
    /// Enqueue only. A successful Stop ack never publishes a terminal result;
    /// the actual interrupt/settlement event completes the panel's run.
    pub fn dispatch(
        &mut self,
        panel: &mut Panel,
        store: &mut impl Store,
        effect: &Effect,
        now: u64,
    ) -> Result<()> {
        Self::validate(panel, &effect.target)?;
        let running = self
            .runs
            .iter_mut()
            .find(|r| r.target == effect.target)
            .ok_or(Error::Stale)?;
        // Stop can queue behind a live steer without waiting for its receipt.
        // Once Cancel is queued, replace the pending steer so it cannot restart the run.
        let stop_supersedes_steer = matches!(effect.kind, EffectKind::Stop)
            && running.actions.front().is_some_and(|action| {
                action.restart.is_some()
                    || action.composer.as_ref().is_some_and(Effect::live_or_queue)
            });
        if !running.actions.is_empty() && !stop_supersedes_steer {
            return Err(Error::Busy);
        }
        let run = effect.target.run.clone().ok_or(Error::Stale)?;
        // Settled by the host (its checks passed, its session kept), the
        // turn ends as it finished: Stop has nothing left to stop.
        if running.release && matches!(effect.kind, EffectKind::Stop) {
            panel.acknowledge(effect.id, true)?;
            return panel.save(store, now);
        }
        // Waiting for its subagents, the run has no process: Stop settles it.
        if running.held.is_some() {
            if !matches!(effect.kind, EffectKind::Stop) {
                return Err(Error::Invalid("run is waiting for its subagents"));
            }
            let result = RunResult::failure("The run was stopped.", true);
            running.held = Some(Event::Completed {
                run: run.clone(),
                result: result.clone(),
            });
            // The host stops its subagents, then releases it.
            self.ended.push((run, result));
            panel.acknowledge(effect.id, true)?;
            return panel.save(store, now);
        }
        let (action, ack) = match &effect.kind {
            EffectKind::Stop => (Action::Cancel(run), true),
            EffectKind::ResolveStall { restart } => (
                Action::ResolveStall {
                    run,
                    restart: *restart,
                },
                false,
            ),
            EffectKind::Answer {
                question,
                answers,
                transport,
                ..
            } if transport == "reply" => (
                Action::Answer {
                    run,
                    item: question.clone(),
                    answers: answers.0.clone(),
                },
                true,
            ),
            EffectKind::Send {
                text,
                steer: true,
                attachments,
                ..
            } if running.handle.supports_steering() => (
                Action::Steer {
                    run,
                    prompt: if attachments.is_empty() {
                        text.clone()
                    } else {
                        format!(
                            "{text}\n\nATTACHED FILES\n{}",
                            serde_json::json!(attachments)
                        )
                    },
                    images: vec![],
                },
                false,
            ),
            _ => return Err(Error::Invalid("unsupported provider effect")),
        };
        panel.save(store, now)?;
        match running.handle.send_checked(action) {
            Ok(pending) => {
                if matches!(effect.kind, EffectKind::Stop) {
                    running.actions.clear();
                }
                running.actions.push_back(PendingAction {
                    effect: ack.then_some(effect.id),
                    restart: None,
                    composer: effect.has_composer_submission().then(|| effect.clone()),
                    direction: None,
                    directed: None,
                    pending,
                    result: None,
                });
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(Error::Busy),
            Err(TrySendError::Disconnected(_)) => {
                Err(Error::Host("provider worker disconnected".into()))
            }
        }
    }

    /// Poll at most `budget` observations in stable run admission order. Failed
    /// durability retains the exact event and position, blocking later delivery
    /// until retry; no publication/receipt is acknowledged or reconstructed.
    pub fn poll(
        &mut self,
        panel: &mut Panel,
        store: &mut impl Store,
        now: u64,
        budget: usize,
    ) -> Result<usize> {
        let mut delivered = 0;
        let mut empty = 0;
        while delivered < budget.min(256) && !self.runs.is_empty() {
            self.cursor %= self.runs.len();
            let running = &mut self.runs[self.cursor];
            while let Some(action) = running.actions.front_mut() {
                if action.result.is_none() {
                    action.result = match action.pending.try_recv() {
                        Ok(value) => Some(value),
                        Err(TryRecvError::Disconnected) => Some(false),
                        Err(TryRecvError::Empty) => None,
                    };
                }
                if let Some(accepted) = action.result {
                    let direction = action
                        .composer
                        .as_ref()
                        .filter(|effect| effect.live_or_queue());
                    if let Some(effect) = action.effect {
                        let mut next = panel.clone();
                        next.acknowledge(effect, accepted)?;
                        if !accepted && let Some(composer) = &action.composer {
                            next.refused_composer_send(composer)?;
                        }
                        next.save(store, now)?;
                        *panel = next;
                    }
                    if let Some(effect) = direction {
                        let run = running.target.run.as_deref().ok_or(Error::Stale)?;
                        let told = action.direction.take();
                        if accepted {
                            if let EffectKind::Send {
                                text, attachments, ..
                            } = &effect.kind
                            {
                                running.directions.push((effect.id, text.clone()));
                                running.attachments.extend(
                                    attachments
                                        .iter()
                                        .map(|attachment| (effect.id, attachment.clone())),
                                );
                                if let Some(told) = told {
                                    running.live.push((told.prompt(), told.images));
                                }
                            }
                            panel.settle_direction(effect, now)?;
                            panel.host_settled_directions(&running.target.thread, run, now);
                        } else {
                            // Taken back from what a recovery asks, and saved
                            // at once: it waits to be the thread's next turn.
                            if let Some(told) = &told {
                                panel.host_refused_direction(
                                    &running.target.thread,
                                    run,
                                    effect.message_id(),
                                    told,
                                    now,
                                );
                            }
                            panel.queue_direction(effect, now)?;
                            panel.defer_save(now);
                            let _ = panel.save(store, now);
                        }
                    }
                    let handled_direction = direction.is_some();
                    let (restart, directed) = running
                        .actions
                        .pop_front()
                        .map_or((None, None), |action| (action.restart, action.directed));
                    let restartable = restart.is_some();
                    if let Some(directed) = directed {
                        running.batch.push((directed, accepted));
                    }
                    // Once nothing else is in flight, the batch settles. A
                    // refusal in it reaches the run only by a restart: the
                    // newest direction's continuation carries every one before
                    // it, so only that one launches, even one the run took live.
                    if running.actions.is_empty() && !running.batch.is_empty() {
                        let run = running.target.run.clone().ok_or(Error::Stale)?;
                        let mut settled = SettledDirections {
                            run: run.clone(),
                            forgotten: vec![],
                            restarted: false,
                        };
                        if running.batch.iter().any(|(_, took)| !took) {
                            settled.restarted =
                                restart.is_some_and(|restart| running.continue_with(restart).is_ok());
                            // Otherwise each one's row reads as not delivered,
                            // saved at once, for the person to send it again.
                            if !settled.restarted {
                                settled.forgotten = running.forget(panel, now);
                                let _ = panel.save(store, now);
                            }
                        }
                        // What the batch left is the run's: only now does the
                        // saved request keep just the newest that fit.
                        panel.host_settled_directions(&running.target.thread, &run, now);
                        running.batch.clear();
                        self.settled_directions.push(settled);
                    }
                    if handled_direction {
                        delivered += 1;
                        continue;
                    }
                    if !accepted && restartable {
                        continue;
                    }
                    if !accepted {
                        return Err(Error::Host("provider rejected action".into()));
                    }
                } else {
                    break;
                }
            }
            if !running.actions.is_empty() {
                self.cursor += 1;
                empty += 1;
                if empty >= self.runs.len() {
                    break;
                }
                continue;
            }
            if running.pending.is_none() {
                if let Some(event) = running.injected.pop_front() {
                    running.pending = Some(event);
                } else if running.held.is_some() {
                    // Released stays set until the completion is delivered,
                    // a failed save included (`releasing`).
                    if running.release {
                        running.pending = running.held.take();
                    } else {
                        self.cursor += 1;
                        empty += 1;
                        if empty >= self.runs.len() {
                            break;
                        }
                        continue;
                    }
                }
            }
            if running.pending.is_none() {
                running.pending = match running.handle.try_event() {
                    Ok(event) => Some(event),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => {
                        Some(Event::Stopped(pm_agents::RUNTIME_STOPPED.into()))
                    }
                };
            }
            if let Some(Event::Completed { result, .. }) = &running.pending
                && running.orchestrated
                && !running.release
                && running.held.is_none()
            {
                // The host decides: deliver, wait for subagents, or continue.
                let run = running.target.run.clone().ok_or(Error::Stale)?;
                self.ended.push((run, result.clone()));
                running.held = running.pending.take();
                let _ = running.handle.send(Action::Shutdown);
                self.cursor += 1;
                continue;
            }
            if let Some(event) = &running.pending {
                let stopped = matches!(event, Event::Stopped(_));
                let completed = matches!(event, Event::Completed { .. });
                let run = running.target.run.clone().ok_or(Error::Stale)?;
                if let Event::Trace { value, .. } = event
                    && value["kind"] == "tool-start"
                {
                    pm_agents::stats::tool_call(&run, &value["itemId"].to_string());
                }
                let thread = running.target.thread.clone();
                // Told once the event is saved: a failed save delivers it again.
                let (mut notice, mut settled, mut session) = (None, None, None);
                let mut memory = None;
                match event {
                    Event::Completed { result, .. } if !running.finished => {
                        notice = Some(Notice::Finished {
                            thread,
                            run: run.clone(),
                            stopped: matches!(
                                result,
                                RunResult::Failure {
                                    cancelled: true,
                                    ..
                                }
                            ),
                        });
                        settled = Some((run, result.clone()));
                    }
                    Event::Stopped(reason) if !running.finished => {
                        settled = Some((run, RunResult::failure(reason.clone(), false)));
                    }
                    Event::Session { id, .. } => session = Some((run.clone(), id.clone())),
                    Event::Trace { value, .. } if value["kind"] == "tool-end" => {
                        let ids: std::collections::BTreeSet<String> = value["effects"]["memory"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|note| note["id"].as_str())
                            .filter(|id| !id.is_empty())
                            .map(str::to_owned)
                            .collect();
                        if !ids.is_empty() {
                            memory = Some((run.clone(), ids));
                        }
                    }
                    Event::Trace { value, .. } if value["kind"] == "question" => {
                        let text = value["questions"]
                            .as_array()
                            .and_then(|q| q.first())
                            .and_then(|q| q["question"].as_str())
                            .unwrap_or_default();
                        if let Some(item) = value["itemId"].as_str() {
                            notice = Some(Notice::Question {
                                thread,
                                run,
                                item: item.into(),
                                text: text.into(),
                            });
                        }
                    }
                    _ => {}
                }
                let receipt = Receipt {
                    source: running.target.run.clone().ok_or(Error::Stale)?,
                    sequence: running.sequence,
                    event: event.clone(),
                };
                let failed_before_reply = matches!(
                    event,
                    Event::Stopped(_)
                        | Event::Completed {
                            result: RunResult::Failure { cancelled: false, .. },
                            ..
                        }
                ) && !running.finished
                    && panel.session(&running.target.thread).is_ok_and(|session| {
                        session.run.as_ref().is_some_and(|run| !run.stopping)
                    });
                if let Some((message, draft)) = running
                    .start_submission
                    .as_ref()
                    .filter(|_| failed_before_reply)
                {
                    let mut next = panel.clone();
                    next.restore_failed_send(
                        &running.target.thread, message.as_deref(), Some(draft),
                    )?;
                    next.provider_event(store, &running.target.thread, &receipt, now)?;
                    *panel = next;
                } else {
                    panel.provider_event(store, &running.target.thread, &receipt, now)?;
                }
                self.notices.extend(notice);
                self.settled.extend(settled);
                self.sessions.extend(session);
                self.memory_writes.extend(memory);
                if matches!(
                    event,
                    Event::Trace { .. }
                        | Event::Progress { .. }
                        | Event::Completed { .. }
                        | Event::Stopped(_)
                ) {
                    running.start_submission = None;
                }
                running.pending = None;
                running.sequence += 1;
                delivered += 1;
                empty = 0;
                if completed {
                    // App Server stays up after a turn; this run owns the process.
                    running.finished = true;
                    running.release = false;
                    let _ = running.handle.send(Action::Shutdown);
                }
                if stopped {
                    self.runs.remove(self.cursor);
                } else {
                    self.cursor += 1;
                }
            } else {
                self.cursor += 1;
                empty += 1;
                if empty >= self.runs.len() {
                    break;
                }
            }
        }
        panel.checkpoint(store, now)?;
        Ok(delivered)
    }
}
