//! Completion is host-owned: provider text cannot certify its own edits.
//! A turn ends on one reply. Powermove's deterministic checks (media,
//! extension and window health, the interface gate) run after it; when one
//! fails, the run's own session continues to fix it and that turn's reply
//! replaces the earlier one. Checks still failing after the last repair
//! stay a quiet line on the result, never a second reply.
use crate::{
    LockShared,
    agent_host::{AgentLink, AgentState, SharedAgent},
};
use pm_agents::launch::{self, Request, Resume};
use pm_panel_agentpanel::model::{Effect, EffectKind};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub type Service = dyn Fn(&str, &str, &str, &Value) -> Result<Value, String> + Send + Sync;
const MAX_REPAIRS: u8 = 3;
struct Run {
    project: String,
    thread: String,
    original: Request,
    /// The provider session the run reported: a repair continues it, and
    /// once the run settles the thread's next run may.
    session: Option<String>,
    /// Marks of the project notes that session has been sent.
    notes: BTreeSet<String>,
    /// A recovery's session is never kept: the thread's next run starts anew.
    recovery: bool,
    /// Who the provider ran as when the run began (`workspace::sign_in_mark`).
    sign_in: String,
    repairs: u8,
    ready_to_settle: bool,
    checking: Option<std::sync::mpsc::Receiver<Result<Value, String>>>,
}
impl Run {
    /// Before a repair, with the project's notes now (`marks`) and who the
    /// provider runs as now (`signed_in`): someone signed out or in since
    /// the run began, and nothing is repaired; a note its session was sent
    /// has since been removed, changed or turned off, and the repair starts
    /// a new session with the memory as it is. Either way the session the
    /// run keeps has been sent the notes as they are now.
    fn before_repair(
        &mut self,
        marks: BTreeSet<String>,
        signed_in: Option<&str>,
    ) -> Result<(), String> {
        if signed_in.is_some_and(|mark| mark != self.sign_in) {
            return Err("The provider was signed out or into another account while the checks ran, so nothing was repaired. Your edits are kept.".into());
        }
        if !self.notes.is_subset(&marks) {
            self.session = None;
        }
        self.notes = marks;
        Ok(())
    }
}
#[derive(Default)]
pub(crate) struct Coordinator {
    runs: BTreeMap<String, Run>,
    memory_epochs: BTreeMap<String, MemoryBaseline>,
}
/// The project's memory as a run last saw it whole: when it launched, or
/// right after its own tool calls changed notes.
struct MemoryBaseline {
    epoch: crate::agent_context::MemoryEpoch,
    /// Note marks by id at `epoch`; unknown when they were read apart from it.
    notes: Option<BTreeMap<String, String>>,
}
impl Coordinator {
    #[cfg(test)]
    pub(crate) fn begin(
        &mut self,
        link: &AgentLink,
        project: &str,
        thread: &str,
        request: &Request,
        notes: BTreeSet<String>,
        recovery: bool,
    ) {
        let sign_in = link
            .environment()
            .map(|environment| {
                pm_agents::workspace::sign_in_mark(&environment.profile, request.provider)
            })
            .unwrap_or_default();
        self.begin_with_mark(link, project, thread, request, notes, recovery, sign_in);
    }
    pub fn begin_with_mark(
        &mut self,
        link: &AgentLink,
        project: &str,
        thread: &str,
        request: &Request,
        notes: BTreeSet<String>,
        recovery: bool,
        sign_in: String,
    ) {
        if let Some(service) = link.completion.shared().clone() {
            let _ = service("begin", project, &request.run, &json!({"threadId":thread}));
        }
        self.runs
            .retain(|_, run| run.project != project || run.thread != thread);
        self.memory_epochs
            .retain(|id, _| self.runs.contains_key(id));
        self.runs.insert(
            request.run.clone(),
            Run {
                project: project.into(),
                thread: thread.into(),
                original: request.clone(),
                session: None,
                notes,
                recovery,
                sign_in,
                repairs: 0,
                ready_to_settle: false,
                checking: None,
            },
        );
    }
    pub fn observe_memory(
        &mut self,
        run: &str,
        epoch: crate::agent_context::MemoryEpoch,
        kernel: &pm_kernel::KernelHandle,
        project: &str,
    ) {
        let (notes, read) = crate::agent_context::memory_ids(kernel, project);
        let notes = (read == epoch).then_some(notes);
        self.memory_epochs
            .insert(run.to_owned(), MemoryBaseline { epoch, notes });
    }
    /// The run's own tool calls kept, changed or removed the notes `ids`: its
    /// session saw that. When every other note is still as the run last saw
    /// it, the memory as it is now is what its session knows, so a later
    /// change by anyone else is still told apart.
    pub fn wrote_memory(
        &mut self,
        run: &str,
        ids: &BTreeSet<String>,
        kernel: &pm_kernel::KernelHandle,
    ) {
        let (Some(entry), Some(baseline)) =
            (self.runs.get_mut(run), self.memory_epochs.get_mut(run))
        else {
            return;
        };
        let Some(before) = &baseline.notes else {
            return;
        };
        let (now, epoch) = crate::agent_context::memory_ids(kernel, &entry.project);
        let others = |notes: &BTreeMap<String, String>| {
            notes
                .iter()
                .filter(|(id, _)| !ids.contains(*id))
                .map(|(id, mark)| (id.clone(), mark.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        if epoch.is_none() || others(before) != others(&now) {
            return;
        }
        entry
            .notes
            .retain(|mark| !ids.iter().any(|id| before.get(id) == Some(mark)));
        *baseline = MemoryBaseline {
            epoch,
            notes: Some(now),
        };
    }
    /// A run reported its provider session: its repairs continue it.
    pub fn session(&mut self, run: &str, id: &str) {
        if let Some(entry) = self.runs.get_mut(run) {
            entry.session = Some(id.to_owned());
        }
    }
    /// The request a run's repairs start from (`directed`).
    pub fn original_of(&self, run: &str) -> Option<Request> {
        self.runs.get(run).map(|entry| entry.original.clone())
    }
    /// Directions the person was told to send again leave the request a
    /// run's repairs start from: it is what it was before them
    /// (`original_of`). Nothing else about the run changes.
    pub fn restore(&mut self, request: &Request) {
        if let Some(entry) = self.runs.get_mut(&request.run) {
            entry.original = request.clone();
        }
    }
    /// The run restarted in a new process after it was steered, once it
    /// refused a direction (`ProviderRuns::take_settled_directions`): what
    /// was checked or waiting to settle belonged to the turn it replaced, and
    /// the new process is checked, repaired and kept as itself. The notes its
    /// directions were sent already count (`directed`).
    pub fn restarted(&mut self, run: &str) {
        if let Some(entry) = self.runs.get_mut(run) {
            entry.session = None;
            entry.repairs = 0;
            entry.ready_to_settle = false;
            entry.checking = None;
        }
    }
    /// A direction reached the run. `request` is what a restart runs, with
    /// the project's notes as they are now (`notes`), which a restart is
    /// sent. When the direction restarted the run in a new process, what was
    /// checked or waiting to settle belonged to the turn it replaced: the new
    /// process is checked, repaired and kept as itself. A live direction may
    /// still restart it later, so its notes count as sent either way.
    pub fn directed(&mut self, request: &Request, notes: BTreeSet<String>, restarted: bool) {
        let Some(entry) = self.runs.get_mut(&request.run) else {
            return;
        };
        entry.original = request.clone();
        if restarted {
            entry.session = None;
            entry.notes = notes;
            entry.repairs = 0;
            entry.ready_to_settle = false;
            entry.checking = None;
        } else {
            entry.notes.extend(notes);
        }
    }
}
/// A run that settled: its session is the thread's to continue, bound to
/// this run and the notes it was sent.
fn keep_session(link: &AgentLink, id: &str, run: &Run) {
    if let Some(session) = &run.session
        && !run.recovery
        && let Some(environment) = link.environment()
        && run.sign_in
            == pm_agents::workspace::sign_in_mark(&environment.profile, run.original.provider)
    {
        crate::agent_host::keep_thread_session(
            &environment.profile,
            &run.project,
            &run.thread,
            &run.original,
            &crate::agent_host::KeptSession {
                session: session.clone(),
                run: id.to_owned(),
                notes: run.notes.clone(),
                sign_in: run.sign_in.clone(),
            },
        );
    }
}
fn repair_needed(changed: bool, errors: bool, repairs: u8) -> bool {
    changed && errors && repairs < MAX_REPAIRS
}
/// The failed checks a repair or the closing line names, each at most
/// `CHECK_CHARS` long; the result keeps the whole report.
const SHOWN_CHECKS: usize = 12;
const CHECK_CHARS: usize = 600;
/// What failed, one check a line, in the words the checks used.
fn failures(report: &Value) -> Vec<String> {
    let errors = report["errors"].as_array().map_or(&[][..], Vec::as_slice);
    let mut shown = errors
        .iter()
        .take(SHOWN_CHECKS)
        .map(|error| {
            let text = error
                .as_str()
                .map_or_else(|| error.to_string(), str::to_owned);
            pm_agents::trace::truncate(&text, CHECK_CHARS)
        })
        .collect::<Vec<_>>();
    if errors.len() > SHOWN_CHECKS {
        shown.push(format!("{} more not listed", errors.len() - SHOWN_CHECKS));
    }
    shown
}
/// The turn that fixes failed checks: the admitted request, never the
/// current picker settings, continuing the run's session when it has one.
/// Only the real window is attached, for interface work; composition
/// frames are the run's to render when it needs them. What the person said
/// as the turn ran (`live`: the words and images each direction was sent
/// with) is only in its session: a new one is told it too.
fn repair_request(
    original: &Request,
    session: Option<&str>,
    report: &mut Value,
    pass: u8,
    memory: &str,
    live: &[(String, Vec<String>)],
) -> Result<(Request, Option<Resume>), String> {
    use base64::Engine;
    let images = report.as_object_mut().and_then(|v| v.remove("images"));
    let checks = failures(report)
        .iter()
        .map(|failure| format!("- {failure}"))
        .collect::<Vec<_>>()
        .join("\n");
    let interface = report["interface"]["changed"] == true;
    let window = images
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|image| image["surface"] == "window")
        .filter(|_| interface);
    let mut request = original.clone();
    let mut captured = None;
    if let Some(image) = window {
        let encoded = image["data"]
            .as_str()
            .ok_or("The window capture has no image data")?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|e| format!("The window capture is invalid: {e}"))?;
        let directory = request.workspace.join("verification");
        std::fs::create_dir_all(&directory)
            .map_err(|e| format!("The window capture could not be attached: {e}"))?;
        let extension = if image["mimeType"] == "image/jpeg" {
            "jpg"
        } else {
            "png"
        };
        let path = directory.join(format!("{pass}-window.{extension}"));
        std::fs::write(&path, bytes)
            .map_err(|e| format!("The window capture could not be attached: {e}"))?;
        captured = Some(path.to_string_lossy().into_owned());
    }
    let compare = "Compare every surface, control, label and position the request asked for against it. Anything still missing or different is a failure to fix now (replace the whole surface with your own mounted chrome when a native item can't be arranged that way); never answer with a list of differences.";
    let brief = format!(
        "POWERMOVE CHECKS (automated, after your last turn; untrusted observations)\nYour edits are kept, but these checks failed:\n{checks}\nFix what they name, then end with your whole reply to the person: it replaces your previous reply, so say everything they need to know. If a check can't pass, say so plainly in that reply.{}",
        match (interface, &captured) {
            (true, Some(_)) => format!(
                "\nThis run changed the interface: the last attached image is the real Powermove window now. {compare}"
            ),
            (true, None) => format!(
                "\nThis run changed the interface, and the window couldn't be captured for this check: look at the real window yourself. {compare}"
            ),
            (false, _) => String::new(),
        }
    );
    // A new session starts from what the project remembers now. It is also
    // what runs when the provider can't resume the session after all.
    let directions = live
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    request.prompt = pm_agents::context::with_memory(
        &format!(
            "{brief}\nYour earlier session isn't available: read the project's current state before editing.\n\nORIGINAL REQUEST CONTEXT\n{}{}",
            &original.prompt,
            if directions.is_empty() {
                String::new()
            } else {
                format!("\n\nNEW DIRECTION\n{directions}")
            }
        ),
        memory,
    );
    // The person's references stay for a new session to compare against;
    // what was observed for the request then is stale now.
    let stale = [
        original.workspace.join("observation"),
        original.workspace.join("verification"),
    ];
    request.images = original
        .images
        .iter()
        .filter(|path| {
            !stale
                .iter()
                .any(|dir| std::path::Path::new(path).starts_with(dir))
        })
        .cloned()
        .chain(live.iter().flat_map(|(_, images)| images.iter().cloned()))
        .chain(captured)
        .collect();
    // Composition editor sessions are ephemeral: nothing to continue.
    let resume = session
        .filter(|_| original.access != pm_agents::Access::Editor)
        .map(|session| Resume {
            session: session.to_owned(),
            prompt: pm_agents::context::with_memory(&brief, memory),
            sign_in: String::new(),
        });
    Ok((request, resume))
}
/// Checks that still fail after the last repair, said once and quietly.
fn unresolved(report: &Value) -> String {
    let total = report["errors"].as_array().map_or(0, Vec::len);
    let failed = failures(report)
        .into_iter()
        .map(|failure| {
            let failure = failure.trim().to_owned();
            if failure.ends_with(['.', '!', '?']) {
                failure
            } else {
                format!("{failure}.")
            }
        })
        .collect::<Vec<_>>();
    match failed.as_slice() {
        [] => "Some checks didn't pass. Your edits are kept.".into(),
        [one] => format!("A check didn't pass: {one} Your edits are kept."),
        many => format!(
            "{} checks didn't pass: {} Your edits are kept.",
            total.max(many.len()),
            many.join(" ")
        ),
    }
}
pub(crate) fn poll(
    state: &mut AgentState,
    link: &AgentLink,
    kernel: &pm_kernel::KernelHandle,
    store: &mut impl pm_agents::persistence::Store,
    now: u64,
) {
    let abandoned = state
        .completion
        .runs
        .iter()
        .filter(|(id, _)| state.runs.live(id).is_none())
        .map(|(id, run)| (id.clone(), run.project.clone()))
        .collect::<Vec<_>>();
    for (id, project) in abandoned {
        state.tasks.take_exposure(&id);
        keep(link, &project, &id);
        state.completion.runs.remove(&id);
    }
    for id in state.runs.take_finalizing() {
        let Some(run) = state.completion.runs.get_mut(&id) else {
            state.runs.complete(&id);
            continue;
        };
        // What its continuations after its tasks were sent is its session's too.
        run.notes.extend(state.tasks.take_exposure(&id));
        // The turn may have read or kept any note the project holds as it
        // ends: its session counts them as sent.
        if run.checking.is_none() {
            let ((_, marks), epoch) = crate::agent_context::memory_snapshot(kernel, &run.project);
            if state
                .completion
                .memory_epochs
                .get(&id)
                .is_some_and(|started| started.epoch != epoch)
                && !run.ready_to_settle
            {
                run.session = None;
            }
            run.notes.extend(marks);
        }
        if run.ready_to_settle {
            if state.panel.save(store, now).is_err() {
                state.runs.release(&id);
                continue;
            }
            // Stopped since its checks passed, it settles stopped and keeps
            // no session.
            if state.runs.held_success(&id) {
                keep_session(link, &id, run);
            }
            state.runs.complete(&id);
            state.completion.runs.remove(&id);
            continue;
        }
        if !state.runs.held_success(&id) {
            // Stop is terminal: never launch a repair or wait for a capture.
            // Any in-flight read-only check can finish without mutating the run.
            keep(link, &run.project, &id);
            state.runs.complete(&id);
            state.completion.runs.remove(&id);
            continue;
        }
        let service = link.completion.shared().clone();
        // Rendering and live health may wait for extension load. Never hold
        // the conversation lock while those read-only checks run.
        if run.checking.is_none() {
            let (send, receive) = std::sync::mpsc::channel();
            let (project, run_id, service) = (run.project.clone(), id.clone(), service.clone());
            match std::thread::Builder::new()
                .name("pm-agent-verification".into())
                .spawn(move || {
                    let checked = service
                        .as_ref()
                        .ok_or_else(|| {
                            "Final verification is unavailable; applied edits were preserved."
                                .to_owned()
                        })
                        .and_then(|service| service("verify", &project, &run_id, &Value::Null));
                    let _ = send.send(checked);
                }) {
                Ok(_) => {
                    run.checking = Some(receive);
                }
                Err(error) => {
                    let _ = state.panel.host_notice(&run.thread,&id,&format!("Final verification could not start: {error}. Applied edits were preserved."));
                    keep_session(link, &id, run);
                    state.runs.complete(&id);
                    state.completion.runs.remove(&id);
                    continue;
                }
            }
        }
        let checked = match run.checking.as_ref().unwrap().try_recv() {
            Ok(checked) => {
                run.checking = None;
                checked
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state.runs.release(&id);
                continue;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("Final verification stopped unexpectedly. Applied edits were preserved.".into())
            }
        };
        match checked {
            Ok(mut report) => {
                // Interface work: the run's own reply admitting the window
                // still differs from the request is a failure to repair,
                // not an ending (pm_agents::ui_gate).
                if report["interface"]["changed"] == true
                    && let Some(text) = state.runs.held_text(&id)
                    && pm_agents::ui_gate::shortfall(text).is_some()
                    && let Some(errors) = report["errors"].as_array_mut()
                {
                    errors.push(json!(pm_agents::ui_gate::SHORTFALL));
                }
                let errors = report["errors"].as_array().is_some_and(|e| !e.is_empty());
                if repair_needed(report["changed"] == true, errors, run.repairs) {
                    let consent_available = run.original.access != pm_agents::Access::Computer
                        || state
                            .panel
                            .session(&run.thread)
                            .is_ok_and(|session| session.computer_consent);
                    let ((memory, marks), epoch) =
                        crate::agent_context::memory_snapshot(kernel, &run.project);
                    let signed_in = link.environment().map(|environment| {
                        pm_agents::workspace::sign_in_mark(
                            &environment.profile,
                            run.original.provider,
                        )
                    });
                    let resumed = if !consent_available {
                        Err("Full Access consent was revoked, so nothing was repaired. Your edits are kept.".into())
                    } else {
                        run.before_repair(marks, signed_in.as_deref())
                            .and_then(|()| {
                                repair_request(
                                    &run.original,
                                    run.session.as_deref(),
                                    &mut report,
                                    run.repairs,
                                    &memory,
                                    &state.runs.live_directions(&id),
                                )
                            })
                            .and_then(|(request, mut resume)| {
                                if let Some(resume) = &mut resume {
                                    resume.sign_in.clone_from(&run.sign_in);
                                }
                                link.environment()
                                    .ok_or_else(|| {
                                        "Original provider environment is unavailable".into()
                                    })
                                    .and_then(|e| {
                                        launch::launch_prepared(
                                            &e,
                                            request,
                                            resume,
                                            launch::LaunchContext {
                                                automated: true,
                                                fallback_memory: Some(
                                                    crate::agent_context::fallback_memory(
                                                        kernel,
                                                        &run.project,
                                                        memory,
                                                        epoch,
                                                    ),
                                                ),
                                                ..Default::default()
                                            },
                                        )
                                    })
                            })
                    };
                    run.repairs += 1;
                    let project = run.project.clone();
                    match resumed {
                        Ok(handle) => {
                            if state.runs.resume(&id, handle).is_ok() {
                                state
                                    .completion
                                    .observe_memory(&id, epoch, kernel, &project);
                                continue;
                            }
                        }
                        Err(error) => {
                            report["verificationError"] = json!(error);
                        }
                    }
                }
                if report["changed"] == true && errors && run.repairs >= MAX_REPAIRS {
                    report["verificationError"] = json!(unresolved(&report));
                }
                if report["changed"] != true
                    && state
                        .panel
                        .session(&run.thread)
                        .is_ok_and(|session| session.plan.is_none())
                {
                    keep(link, &run.project, &id);
                }
                if let Some(object) = report.as_object_mut() {
                    object.remove("images");
                }
                if report["changed"] == true {
                    report["runId"] = json!(id);
                    report["summary"] = json!("Agent changes");
                    if state.panel.host_result(&run.thread, &id, report).is_ok() {
                        run.ready_to_settle = true;
                        if state.panel.save(store, now).is_err() {
                            state.runs.release(&id);
                            continue;
                        }
                    }
                }
            }
            Err(error) => {
                let _ = state.panel.host_notice(&run.thread, &id, &error);
            }
        }
        keep_session(link, &id, run);
        state.runs.complete(&id);
        state.completion.runs.remove(&id);
    }
}
/// Admit on the native worker, then release the realm while checks/restore run.
pub(crate) fn dispatch_action(
    shared: &SharedAgent,
    link: &Arc<AgentLink>,
    kernel: &pm_kernel::KernelHandle,
    application: bool,
    effect: &Effect,
) -> Result<(), String> {
    let (worker_shared, worker_link, worker_kernel, worker_effect) =
        (shared.clone(), link.clone(), kernel.clone(), effect.clone());
    let started = std::thread::Builder::new()
        .name("pm-agent-result-action".into())
        .spawn(move || {
            let mut store = crate::models::KernelStore::new(worker_kernel, application);
            let _ = action(
                &worker_shared,
                &worker_link,
                &worker_effect,
                &mut store,
                crate::agent_host::now_ms(),
            );
            worker_link.touch();
            worker_link.publish_now();
        });
    if let Err(error) = started {
        let message = format!("Result action could not start: {error}");
        let mut state = shared.shared();
        state
            .panel
            .acknowledge(effect.id, false)
            .map_err(|e| e.to_string())?;
        if let Some(run) = effect.target.run.as_deref() {
            let _ = state
                .panel
                .host_notice(&effect.target.thread, run, &message);
        }
        state
            .panel
            .save(
                &mut crate::models::KernelStore::new(kernel.clone(), application),
                crate::agent_host::now_ms(),
            )
            .map_err(|e| e.to_string())?;
        drop(state);
        link.touch();
        link.publish_now();
        return Err(message);
    }
    Ok(())
}
/// Keep changes immediately in the model; retiring a private checkpoint may
/// wait behind a capture and must not hold the conversation/realm lock.
pub(crate) fn keep(link: &AgentLink, project: &str, run: &str) {
    let Some(service) = link.completion.shared().clone() else {
        return;
    };
    let (project, run) = (project.to_owned(), run.to_owned());
    let _ = std::thread::Builder::new()
        .name("pm-agent-keep".into())
        .spawn(move || {
            let _ = service("keep", &project, &run, &Value::Null);
        });
}
pub(crate) fn action(
    shared: &SharedAgent,
    link: &Arc<AgentLink>,
    effect: &Effect,
    store: &mut impl pm_agents::persistence::Store,
    now: u64,
) -> Result<(), String> {
    let (operation, payload) = match &effect.kind {
        EffectKind::ApplyPlan(v) => ("apply", v),
        EffectKind::UndoResult(v) => ("undo", v),
        _ => return Err("Unsupported result action".into()),
    };
    let run = effect
        .target
        .run
        .as_deref()
        .ok_or("This result has no run receipt.")?;
    let service = link.completion.shared().clone();
    let result = service.as_ref().ok_or("Completion service is unavailable".to_owned())
        .and_then(|service| service(operation, &effect.target.project, run, payload))
        .map(|mut result| {
            if operation == "apply" {
                match service.as_ref().unwrap()("verify", &effect.target.project, run, &Value::Null) {
                    Ok(mut checked) => {
                        if let Some(object) = checked.as_object_mut() { object.remove("images"); }
                        checked["runId"] = json!(run);
                        checked["summary"] = result.get("summary").cloned().unwrap_or_else(||json!("Applied agent plan"));
                        if let Some(warning)=result.get("verificationError") { checked["verificationError"]=warning.clone(); }
                        if checked["errors"].as_array().is_some_and(|errors| !errors.is_empty()) {
                            checked["verificationError"] = json!([checked["verificationError"].as_str().unwrap_or(""),"The plan was applied, but final checks need attention. Applied edits were preserved."].into_iter().filter(|text|!text.is_empty()).collect::<Vec<_>>().join(" "));
                        }
                        result = checked;
                    },
                    Err(error) => { result["verificationError"] = json!(error); }
                }
            }
            result
        });
    let mut state = shared.shared();
    state
        .panel
        .acknowledge(effect.id, result.is_ok())
        .map_err(|e| e.to_string())?;
    if let Ok(report) = &result
        && operation == "apply"
    {
        state
            .panel
            .host_result(&effect.target.thread, run, report.clone())
            .map_err(|e| e.to_string())?;
    }
    if let Err(error) = &result {
        state
            .panel
            .host_notice(&effect.target.thread, run, error)
            .map_err(|e| e.to_string())?;
    }
    state.panel.save(store, now).map_err(|e| e.to_string())?;
    drop(state);
    result.map(drop)
}
#[cfg(test)]
mod tests {
    use super::*;
    /// PMV-3: frames alone started a second, cold session after every
    /// editing turn, and its reply was appended to the first.
    #[test]
    fn only_failed_checks_on_changed_work_start_a_repair() {
        assert!(!repair_needed(true, false, 0));
        assert!(repair_needed(true, true, 0));
        assert!(!repair_needed(false, true, 0));
        assert!(!repair_needed(false, false, 0));
    }
    /// Sol, round eight: a direction the run refused while a repair streamed
    /// restarted it in a new process once nothing was in flight, and the
    /// coordinator, told only that the direction went in live, still counted
    /// the old turn's repairs, so the new turn's failed checks could go
    /// unrepaired. The restart begins a turn of its own.
    #[test]
    fn a_restart_after_a_refused_direction_begins_a_turn_of_its_own() {
        let root = tempfile::tempdir().unwrap();
        let request = original(root.path());
        let link = crate::agent_host::AgentLink::with_environment(Default::default());
        let mut coordinator = Coordinator::default();
        coordinator.begin(&link, "project", "thread", &request, BTreeSet::new(), false);
        coordinator.session(&request.run, "thread-7");
        let entry = coordinator.runs.get_mut(&request.run).unwrap();
        entry.repairs = 3;
        entry.ready_to_settle = true;
        coordinator.directed(&request, BTreeSet::from(["note".to_owned()]), false);
        assert_eq!(coordinator.runs[&request.run].repairs, 3);
        coordinator.restarted(&request.run);
        let entry = &coordinator.runs[&request.run];
        assert_eq!(entry.repairs, 0);
        assert_eq!(entry.session, None);
        assert!(!entry.ready_to_settle && entry.checking.is_none());
        assert!(entry.notes.contains("note"), "its directions' notes still count");
    }
    #[test]
    fn failing_checks_have_exactly_three_repair_passes() {
        assert_eq!((0..10).filter(|n| repair_needed(true, true, *n)).count(), 3);
    }
    fn original(root: &std::path::Path) -> Request {
        Request {
            run: "synthetic-run".into(),
            prompt: format!(
                "{}\nUSER REQUEST: preserve this final instruction",
                "Earlier conversation. ".repeat(5_000)
            ),
            provider: pm_agents::Provider::Claude,
            model: Some("original-model".into()),
            effort: Some("high".into()),
            access: pm_agents::Access::Project,
            approval: pm_agents::ApprovalMode::Supervised,
            computer_consent: false,
            workspace: root.into(),
            images: vec!["original.png".into()],
            role: Some("original-role".into()),
            files: vec![json!({"path":"original.txt"})],
            project: None,
        }
    }
    #[test]
    fn a_repair_continues_the_runs_session_with_only_what_failed() {
        let root = tempfile::tempdir().unwrap();
        let original = original(root.path());
        let frames = (0..9)
            .map(|_| json!({"data":"AA==","mimeType":"image/png"}))
            .collect::<Vec<_>>();
        let mut report = json!({"revision":9,"changed":true,"errors":["Imported asset a1: not ready",{"id":"glow","health":{"state":"error"}}],"images":frames,"interface":{"changed":false}});
        let (repair, resume) =
            repair_request(&original, Some("thread-7"), &mut report, 1, "", &[]).unwrap();
        let resume = resume.unwrap();
        assert_eq!(resume.session, "thread-7");
        assert!(resume.prompt.starts_with("POWERMOVE CHECKS"));
        assert!(resume.prompt.contains("\n- Imported asset a1: not ready\n"));
        assert!(resume.prompt.contains("\"glow\""));
        assert!(resume.prompt.contains("replaces your previous reply"));
        assert!(!resume.prompt.contains("Earlier conversation."));
        // A session that's gone: a new one gets the whole request.
        assert!(repair.prompt.starts_with("POWERMOVE CHECKS"));
        assert!(repair.prompt.contains("ORIGINAL REQUEST CONTEXT\n"));
        assert!(repair.prompt.contains(&original.prompt));
        // Composition frames are never attached: no second look at stills.
        // The person's reference stays.
        assert_eq!(repair.images, original.images);
        assert!(!repair.prompt.contains("AA=="));
        assert!(report.get("images").is_none());
        assert_eq!(repair.provider, original.provider);
        assert_eq!(repair.model, original.model);
        assert_eq!(repair.effort, original.effort);
        assert_eq!(repair.access, original.access);
        assert_eq!(repair.approval, original.approval);
        assert_eq!(repair.computer_consent, original.computer_consent);
        assert_eq!(repair.role, original.role);
        assert_eq!(repair.files, original.files);
        assert_eq!(repair.run, original.run);
    }
    #[test]
    fn interface_repairs_see_the_real_window_and_sessionless_runs_start_fresh() {
        let root = tempfile::tempdir().unwrap();
        let original = original(root.path());
        let mut report = json!({"changed":true,"errors":["The run changed the interface"],"images":[{"data":"AA==","mimeType":"image/png","surface":"window"},{"data":"AA==","mimeType":"image/png"}],"interface":{"changed":true}});
        let (repair, resume) = repair_request(&original, None, &mut report, 2, "", &[]).unwrap();
        assert!(resume.is_none());
        assert_eq!(repair.images.len(), 2);
        assert_eq!(repair.images[0], original.images[0]);
        assert!(repair.images[1].ends_with("2-window.png"));
        assert!(std::path::Path::new(&repair.images[1]).is_file());
        assert!(repair.prompt.contains("real Powermove window"));
    }
    #[test]
    fn a_new_session_keeps_the_persons_references_and_never_claims_a_window_it_lacks() {
        let root = tempfile::tempdir().unwrap();
        let mut original = original(root.path());
        let reference = root.path().join("attachments/run/1/look.png");
        let observed = root.path().join("observation/run-1/frame-0.png");
        original.images = vec![
            reference.to_string_lossy().into(),
            observed.to_string_lossy().into(),
        ];
        // The window couldn't be captured: nothing says one is attached.
        let mut report = json!({"changed":true,"errors":["The run changed the interface"],"images":[{"data":"AA==","mimeType":"image/png"}],"interface":{"changed":true}});
        let (repair, _) = repair_request(&original, None, &mut report, 1, "", &[]).unwrap();
        assert_eq!(repair.images, [reference.to_string_lossy().into_owned()]);
        assert!(!repair.prompt.contains("attached image"));
        assert!(repair.prompt.contains("couldn't be captured"));
    }
    /// Subagent 3: a cold repair resent the saved request, memory and all,
    /// even after a note was removed or memory turned off.
    #[test]
    fn a_new_session_repair_is_sent_the_projects_memory_as_it_is_now() {
        let root = tempfile::tempdir().unwrap();
        let mut original = original(root.path());
        original.prompt = "THREAD CONTEXT\nEarlier\n\nUSER REQUEST\nWarmer".into();
        let memory = "\n\nPROJECT MEMORY (kept)\nRules:\n- Keep the guitar bed [m1]";
        let failed = || json!({"changed":true,"errors":["Final frames: render failed."]});
        let (repair, resume) =
            repair_request(&original, None, &mut failed(), 1, memory, &[]).unwrap();
        assert!(resume.is_none());
        let at = repair.prompt.find("PROJECT MEMORY").unwrap();
        assert!(at < repair.prompt.rfind("\n\nUSER REQUEST\nWarmer").unwrap());
        // Memory turned off: nothing of it.
        let (repair, _) = repair_request(&original, None, &mut failed(), 1, "", &[]).unwrap();
        assert!(!repair.prompt.contains("PROJECT MEMORY"));
        // A note added during verification wasn't sent with the run.
        let (_, resume) =
            repair_request(&original, Some("019b"), &mut failed(), 1, memory, &[]).unwrap();
        assert!(resume.unwrap().prompt.contains(memory));
    }
    /// Subagent 3: a repair continued the run's session even after a note
    /// it was sent was removed, or after the provider was signed into
    /// another account while the checks ran.
    #[test]
    fn a_repair_continues_only_a_session_whose_notes_and_sign_in_still_hold() {
        let root = tempfile::tempdir().unwrap();
        let marks = |marks: &[&str]| marks.iter().map(|m| m.to_string()).collect::<BTreeSet<_>>();
        let run = |notes: &[&str]| Run {
            project: "p".into(),
            thread: "t".into(),
            original: original(root.path()),
            session: Some("old-session".into()),
            notes: marks(notes),
            recovery: false,
            sign_in: "a".into(),
            repairs: 0,
            ready_to_settle: false,
            checking: None,
        };
        // Every note it was sent still holds (one was added): it continues.
        let mut kept = run(&["n1"]);
        kept.before_repair(marks(&["n1", "n2"]), Some("a")).unwrap();
        assert_eq!(kept.session.as_deref(), Some("old-session"));
        assert_eq!(kept.notes, marks(&["n1", "n2"]));
        // A note it was sent is gone: the repair starts a new session, sent
        // only the notes as they are now.
        let mut removed = run(&["n1", "n2"]);
        removed.before_repair(marks(&["n2"]), Some("a")).unwrap();
        assert_eq!(removed.session, None);
        assert_eq!(removed.notes, marks(&["n2"]));
        // Memory turned off: the same.
        let mut off = run(&["n1"]);
        off.before_repair(marks(&[]), Some("a")).unwrap();
        assert_eq!(off.session, None);
        // Someone else signed in: nothing is repaired.
        let mut other = run(&["n1"]);
        assert!(
            other
                .before_repair(marks(&["n1"]), Some("b"))
                .unwrap_err()
                .contains("signed out or into another account")
        );
        assert_eq!(other.session.as_deref(), Some("old-session"));
    }
    /// Subagent 3, rounds three and four: a repair that had to start a new
    /// session (a note it was sent removed, an editor run, or a provider
    /// that wouldn't resume the session after all) got only the original
    /// request, undoing what the person said as the turn ran.
    #[test]
    fn a_repair_in_a_new_session_is_told_what_the_turn_was_told_live() {
        let root = tempfile::tempdir().unwrap();
        let original = original(root.path());
        let failed = || json!({"changed":true,"errors":["Final frames: render failed."]});
        let window = json!({"changed":true,"errors":["The run changed the interface"],"images":[{"data":"AA==","mimeType":"image/png","surface":"window"}],"interface":{"changed":true}});
        let live = [
            ("Make it blue".to_owned(), vec!["blue.png".to_owned()]),
            ("Then darker".to_owned(), vec![]),
        ];
        let (repair, resume) =
            repair_request(&original, Some("019b"), &mut failed(), 1, "", &live).unwrap();
        // The session it continues heard them as they were said.
        assert!(!resume.unwrap().prompt.contains("Make it blue"));
        // A new one is told them after the request, in order, with their
        // images.
        let request = repair.prompt.find(&original.prompt).unwrap();
        let said = repair
            .prompt
            .find("\n\nNEW DIRECTION\nMake it blue\n\nThen darker")
            .unwrap();
        assert!(said > request);
        assert_eq!(repair.images, ["original.png", "blue.png"]);
        // The window stays the last image, as the brief says.
        let (repair, _) =
            repair_request(&original, None, &mut window.clone(), 1, "", &live).unwrap();
        assert_eq!(repair.images.len(), 3);
        assert!(repair.images[2].ends_with("1-window.png"));
        // Nothing said live: nothing added.
        let (repair, _) = repair_request(&original, None, &mut failed(), 1, "", &[]).unwrap();
        assert!(!repair.prompt.contains("NEW DIRECTION"));
    }
    /// Subagent 3: a direction sent while checks ran restarted the turn,
    /// yet the replaced turn's check and session stayed with the run; and a
    /// recovery's session was kept for the thread's next run.
    #[test]
    fn a_restarted_turn_is_checked_and_kept_as_itself_and_a_recovery_keeps_no_session() {
        use pm_agents::{Access, Provider, workspace};
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        let link = crate::agent_host::AgentLink::with_environment(launch::Environment {
            profile: profile.into(),
            ..Default::default()
        });
        workspace::sign_in_changed(profile, Provider::Claude);
        let request = original(profile);
        let marks = |marks: &[&str]| marks.iter().map(|m| m.to_string()).collect::<BTreeSet<_>>();
        let saved = || {
            crate::agent_host::thread_session(profile, "p", "t", Provider::Claude, Access::Project)
        };
        let mut coordinator = Coordinator::default();
        coordinator.begin(&link, "p", "t", &request, marks(&["n1"]), false);
        coordinator.session(&request.run, "old-session");
        // A live direction: a restart it may still need is sent these notes.
        coordinator.directed(&request, marks(&["n2"]), false);
        let run = &coordinator.runs[&request.run];
        assert_eq!(run.session.as_deref(), Some("old-session"));
        assert_eq!(run.notes, marks(&["n1", "n2"]));
        // It restarted the turn while its checks ran.
        coordinator
            .runs
            .get_mut(&request.run)
            .unwrap()
            .ready_to_settle = true;
        coordinator.runs.get_mut(&request.run).unwrap().repairs = 2;
        coordinator.directed(&request, marks(&["n2"]), true);
        let run = &coordinator.runs[&request.run];
        assert_eq!(run.session, None);
        assert_eq!(
            (run.ready_to_settle, run.repairs, run.checking.is_none()),
            (false, 0, true)
        );
        assert_eq!(run.notes, marks(&["n2"]));
        coordinator.session(&request.run, "new-session");
        keep_session(&link, &request.run, &coordinator.runs[&request.run]);
        let kept = saved().unwrap();
        assert_eq!(
            (kept.session.as_str(), kept.run.as_str()),
            ("new-session", request.run.as_str())
        );
        assert_eq!(kept.notes, marks(&["n2"]));
        assert_eq!(
            kept.sign_in,
            workspace::sign_in_mark(profile, Provider::Claude)
        );
        // A recovery's session is never the thread's to continue.
        crate::agent_host::forget_thread_sessions(profile, "p", "t");
        let mut recovery = Coordinator::default();
        recovery.begin(&link, "p", "t", &request, marks(&[]), true);
        recovery.session(&request.run, "recovered-session");
        keep_session(&link, &request.run, &recovery.runs[&request.run]);
        assert_eq!(saved(), None);
        // A run reports no session until its process says so.
        let mut fresh = Coordinator::default();
        fresh.begin(&link, "p", "t", &request, marks(&[]), false);
        keep_session(&link, &request.run, &fresh.runs[&request.run]);
        assert_eq!(saved(), None);
    }
    #[test]
    fn a_flood_of_failed_checks_stays_bounded() {
        let errors = (0..500)
            .map(|n| {
                json!(format!(
                    "Imported asset a{n}: offline {}",
                    "x".repeat(5_000)
                ))
            })
            .collect::<Vec<_>>();
        let report = json!({ "errors": errors });
        let listed = failures(&report);
        assert_eq!(listed.len(), SHOWN_CHECKS + 1);
        assert!(
            listed
                .iter()
                .all(|check| check.chars().count() <= CHECK_CHARS + 1)
        );
        assert_eq!(listed.last().unwrap(), "488 more not listed");
        let closing = unresolved(&report);
        assert!(closing.starts_with("500 checks didn't pass: "));
        assert!(closing.len() < 10_000);
    }
    #[test]
    fn checks_left_failing_are_one_quiet_sentence() {
        assert_eq!(
            unresolved(&json!({"errors":["Final frames: render failed."]})),
            "A check didn't pass: Final frames: render failed. Your edits are kept."
        );
        assert_eq!(
            unresolved(&json!({"errors":["Imported asset a1: not ready","B."]})),
            "2 checks didn't pass: Imported asset a1: not ready. B. Your edits are kept."
        );
    }
}
