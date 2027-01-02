//! A suspended MCP write owns its session on a worker until release. The
//! provider gets a held acknowledgement after four seconds, never a retry.
use super::*;
use std::{
    sync::{atomic::AtomicBool, mpsc},
    time::{Duration, Instant},
};
/// Whether the project still has `id`: a layer, or one of its compositions.
fn in_project(root: &pm_model::Node, id: &str) -> bool {
    pm_kernel::model::find_layer(root, id).is_some()
        || root.get("comps").is_some_and(|comps| comps.get(id).is_some())
}
pub(super) struct PendingHold {
    receive: mpsc::Receiver<(Option<Active>, Result<Value>)>,
    cancel: Arc<AtomicBool>,
}
fn order() -> &'static Mutex<std::collections::VecDeque<(String, u64)>> {
    static ORDER: std::sync::OnceLock<Mutex<std::collections::VecDeque<(String, u64)>>> =
        std::sync::OnceLock::new();
    ORDER.get_or_init(Default::default)
}
struct Ticket {
    project: String,
    id: u64,
}
impl Ticket {
    fn new(project: &str, document: u64) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let project = format!("{project}/{document}");
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        order().lock().unwrap().push_back((project.clone(), id));
        Self { project, id }
    }
    fn queued(project: &str, document: u64) -> bool {
        let key = format!("{project}/{document}");
        order().lock().unwrap().iter().any(|(p, _)| p == &key)
    }
    fn first(&self) -> bool {
        order()
            .lock()
            .unwrap()
            .iter()
            .find(|(project, _)| project == &self.project)
            .is_some_and(|(_, id)| *id == self.id)
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        order().lock().unwrap().retain(|(_, id)| *id != self.id);
    }
}
impl McpSession {
    pub(super) fn take_hold(&mut self, wait: bool) -> Result<bool> {
        self.take_hold_for(wait.then(|| Duration::from_millis(crate::coedit::TOOL_WAIT_MS)))
    }
    /// Takes a held write's outcome when it has one, waiting up to `wait`.
    pub(super) fn take_hold_for(&mut self, wait: Option<Duration>) -> Result<bool> {
        let Some(pending) = self.pending.take() else {
            return Ok(true);
        };
        let result = if let Some(wait) = wait {
            pending
                .receive
                .recv_timeout(wait)
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => mpsc::TryRecvError::Empty,
                    mpsc::RecvTimeoutError::Disconnected => mpsc::TryRecvError::Disconnected,
                })
        } else {
            pending.receive.try_recv()
        };
        match result {
            Ok((active, result)) => {
                self.active = active;
                self.hold_note = Some(match result {
                    Ok(value) => value,
                    Err(error) => {
                        json!({"status":"dropped","reason":error.message,"error":error.code})
                    }
                });
                Ok(true)
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.pending = Some(pending);
                Ok(false)
            }
            Err(_) => Err(Error::unavailable("held MCP write worker stopped")),
        }
    }
    /// Asks a held write to drop instead of landing.
    pub(super) fn cancel_pending(&self) {
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Release);
        }
    }
    pub(super) fn cancel_hold(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Release);
        }
        let _ = self.take_hold(true);
    }
    pub(super) fn defer_if_touched(&mut self, name: &str, args: &Value) -> Result<Option<Value>> {
        // Legacy external MCP connections retain their synchronous folding
        // contract. Co-edit admission belongs to an explicitly bound run.
        if self.agent_token.is_none()
            || self.bypass_hold
            || !super::EDITS.contains(&name)
        {
            return Ok(None);
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(None);
        };
        let Some(project) = active.project.clone() else {
            return Ok(None);
        };
        let (host, baseline, yours_from) = {
            let mut automation = Automation::fenced(&self.host, active.document)?;
            let original = automation.original_view(&project)?;
            let target = args["compositionId"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| active.default_comp.clone());
            let non_open = target
                .as_ref()
                .is_some_and(|id| original.snapshot.render_comp() != *id);
            automation.composition = target;
            let view = automation.view(&project)?;
            let comp = view.snapshot.open_comp();
            if active.focus_comp != comp {
                active
                    .comp_focus
                    .insert(active.focus_comp.clone(), std::mem::take(&mut active.focus));
                active.focus = active.comp_focus.get(&comp).cloned().unwrap_or_default();
                active.focus_comp = comp;
            }
            // This admission is bound to an agent run. Even a cancelled
            // gesture advances the revision, so refresh before the no-hold
            // fast return. Unbound MCP retains its original revision guard.
            refresh(active, &mut automation, &project, self.writer)?;
            for command in args["commands"].as_array().into_iter().flatten() {
                let target = command["target"]
                    .as_str()
                    .filter(|t| !t.starts_with('$'))
                    .or_else(|| active.focus.first().map(String::as_str));
                if let Some(target) = target {
                    if active.known_layers.contains(target)
                        && view.snapshot.root().is_none_or(|r| !in_project(r, target))
                    {
                        return Err(Error {
                            code: "target_removed".into(),
                            message: format!(
                                "The user deleted {target}. Skip it, do not recreate it, and mention it in your reply."
                            ),
                            backing: None,
                        });
                    }
                }
            }
            if non_open {
                return Ok(None);
            }
            let Some(host) = automation.coedit_host() else {
                return Ok(None);
            };
            let touching = host
                .kernel
                .published(&project)
                .is_some_and(|p| p.entry.is_some())
                || crate::coedit::typing(&project)
                || Ticket::queued(&project, view.snapshot.doc_id);
            if !touching {
                return Ok(None);
            }
            let published = host.kernel.published(&project);
            let baseline = published
                .as_ref()
                .and_then(|p| p.entry_before.clone())
                .unwrap_or(view.snapshot);
            // The document as it was before the person's edit, in the
            // kernel's own form, to tell what they change while this waits.
            let yours_from =
                published.map(|p| p.entry_before.clone().unwrap_or(p.snapshot.clone()));
            (host, baseline, yours_from)
        };
        let mut worker = McpSession {
            host: self.host.clone(),
            active: self.active.take(),
            agent_token: self.agent_token.clone(),
            writer: self.writer,
            closed: false,
            pending: None,
            bypass_hold: true,
            hold_note: None,
            // This worker only replays the four editing tools admitted above.
            // Panel tools stay on the parent session and use its trusted lease.
            panel_lease: None,
            aero_project: None,
            opened: None,
            aero_revision: None,
            cut_out_of: None,
            aero_captions: false,
            rolled_back: false,
            script_deadline: None,
            script_clock: None,
            script_published: Vec::new(),
            script_halt: None,
            script_live: None,
            connection_lost: Arc::default(),
            defer_reads: false,
            deferred: None,
            failed_script: None,
            script_shown: Vec::new(),
            script_not_shown: 0,
            script_wrote: false,
            script_watched: Vec::new(),
            script_watch_spent: crate::watch::Room::NONE,
            heard: self.heard,
            heard_held: 0.,
            heard_in: None,
            client: self.client.clone(),
            implicit: self.implicit,
            progress_sink: None,
            script_frames: Arc::new(Mutex::new(FrameStore::default())),
            script_state: std::collections::BTreeMap::new(),
            script_overflow: None,
            script_focus: None,
            seen_comp: None,
            presenting: false,
            presented: Vec::new(),
            control_plane: crate::control_plane::SessionControlPlane::default(),
            script_ui: None,
            ui: self.ui.clone(),
        };
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let name = name.to_owned();
        let args = args.clone();
        host.publish_presence(crate::presence::Presence {
            project: project.clone(),
            run: worker.active.as_ref().unwrap().run.clone(),
            step: baseline.revision,
            kind: crate::presence::Kind::Held,
            layer: worker.active.as_ref().unwrap().focus.last().cloned(),
            property: None,
            times: Vec::new(),
        });
        let ticket = Ticket::new(&project, baseline.doc_id);
        std::thread::spawn(move || {
            let ticket = ticket;
            let events = host.kernel.subscribe();
            let result = (|| {
                let waiting_since = Instant::now();
                let mut released: Option<Instant> = None;
                loop {
                    if waiting_since.elapsed() >= Duration::from_millis(crate::coedit::MAX_HOLD_MS)
                    {
                        return Ok(
                            json!({"status":"dropped","reason":"The user kept editing beyond the hold limit. This write expired; do not retry it."}),
                        );
                    }
                    if stop.load(Ordering::Acquire) || worker.run_revoked() {
                        return Ok(
                            json!({"status":"dropped","reason":"The run stopped before this write landed."}),
                        );
                    }
                    let publication = host.kernel.published(&project).ok_or_else(|| {
                        Error::conflict("The project closed while the write waited.")
                    })?;
                    if publication.snapshot.doc_id != baseline.doc_id {
                        return Err(Error::conflict(
                            "The project reopened while the write waited.",
                        ));
                    }
                    if !ticket.first()
                        || publication.entry.is_some()
                        || crate::coedit::typing(&project)
                    {
                        released = None;
                    } else {
                        let start = released.get_or_insert_with(Instant::now);
                        if start.elapsed() >= Duration::from_millis(crate::coedit::RELEASE_DELAY_MS)
                        {
                            break;
                        }
                    }
                    let _ = events.recv_timeout(Duration::from_millis(50));
                }
                if !host.wait_if_paused(&project, || {
                    !stop.load(Ordering::Acquire)
                        && !worker.run_revoked()
                        && waiting_since.elapsed()
                            < Duration::from_millis(crate::coedit::MAX_HOLD_MS)
                }) {
                    return Ok(
                        json!({"status":"dropped","reason":"The run stopped before this write landed."}),
                    );
                }
                let mut automation = worker
                    .host
                    .lock()
                    .map_err(|_| Error::unavailable("MCP host stopped"))?;
                let current = automation.view(&project)?.snapshot;
                let active = worker.active.as_mut().unwrap();
                for target in active.focus.iter().map(String::as_str).chain(
                    args["commands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["target"].as_str()),
                ) {
                    if baseline
                        .root()
                        .is_some_and(|r| pm_kernel::model::find_layer(r, target).is_some())
                        && current
                            .root()
                            .is_none_or(|r| pm_kernel::model::find_layer(r, target).is_none())
                    {
                        return Err(Error {
                            code: "target_removed".into(),
                            message: format!(
                                "The user deleted {target}. Skip it and mention the skipped target in your reply; do not recreate it unless asked."
                            ),
                            backing: None,
                        });
                    }
                }
                // Plan the complete operation on the released document. In
                // particular, never replay patches from a provisional drag.
                refresh(active, &mut automation, &project, worker.writer)?;
                drop(automation);
                let landing_on = host
                    .kernel
                    .published(&project)
                    .map(|p| (p.snapshot.clone(), p.changes.clone()));
                let mut result = worker.dispatch_inner(&name, &args)?;
                result["status"] = json!("applied");
                // The write lands on the latest document. If it replaced
                // values the person changed while it waited, say so to them
                // (with Undo) and to the agent.
                let landed = host.kernel.published(&project).map(|p| p.snapshot.clone());
                if let (Some(before), Some((current, changes)), Some(after)) =
                    (yours_from.as_ref(), landing_on.as_ref(), landed.as_ref())
                    && let Some(overwrite) = crate::overwrite::Overwrite::between(
                        &project,
                        super::agent_name(worker.agent_token.as_deref()),
                        before,
                        current,
                        after,
                        changes,
                    )
                {
                    result["overwrote"] = overwrite.described();
                    result["note"] = json!(
                        "This replaced values the person changed while the write waited. They were told and can undo it. Mention it in your reply; don't reapply it if they undo."
                    );
                    host.publish_overwrite(overwrite);
                }
                Ok(result)
            })();
            if let Some(active) = &worker.active {
                host.publish_presence(crate::presence::Presence {
                    project: project.clone(),
                    run: active.run.clone(),
                    step: baseline.revision,
                    kind: if matches!(&result,Ok(v) if v["status"]=="applied") {
                        crate::presence::Kind::Landed
                    } else {
                        crate::presence::Kind::Dropped
                    },
                    layer: active.focus.last().cloned(),
                    property: None,
                    times: Vec::new(),
                });
            }
            let active = worker.active.take();
            if let Err(mpsc::SendError((active, _))) = send.send((active, result)) {
                worker.active = active;
                let _ = worker.finish(true);
            }
            worker.closed = true;
        });
        self.pending = Some(PendingHold { receive, cancel });
        // The first result waits up to four seconds. Later calls report held
        // until the worker's single queued write resolves.
        let pending = self.pending.take().unwrap();
        let started = Instant::now();
        match pending
            .receive
            .recv_timeout(Duration::from_millis(crate::coedit::TOOL_WAIT_MS))
        {
            Ok((active, result)) => {
                if let Some(deadline) = self.script_deadline.as_mut() {
                    *deadline += started.elapsed();
                }
                self.active = active;
                result.map(Some)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(deadline) = self.script_deadline.as_mut() {
                    *deadline += started.elapsed();
                }
                self.pending = Some(pending);
                if self.script_deadline.is_some() {
                    Ok(Some(json!({
                        "status": "held_by_user_input",
                        "heldByUserInput": true,
                        "reason": "The user is editing this value. Write held by user input and decoupled from script timeout; do not retry it."
                    })))
                } else {
                    Ok(Some(
                        json!({"status":"held","reason":"The user is editing this value. Your change will resolve when they finish; do not retry it."}),
                    ))
                }
            }
            Err(_) => Err(Error::unavailable("held write worker stopped")),
        }
    }
}
