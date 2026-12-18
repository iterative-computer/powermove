//! Explicit turn undo, with the user's changes retained after confirmation,
//! and its Redo. Each Undo or Redo of a turn writes as a writer of its own,
//! so that one step can later be undone by itself: the turn's Redo (and
//! after a Redo, its Undo again) is checked for conflicts like the Undo.
use crate::{
    alert::{Alert, Button},
    session::Controller,
};
use gpui::Context;
use pm_kernel::{Caller, HistoryCall, KernelError, KernelHandle, Origin, Reply, Request, Writer};
use pm_shell::AgentStatus;

#[derive(Debug, PartialEq)]
enum UndoResult {
    Applied {
        changed: bool,
    },
    Confirm,
    Failed {
        title: &'static str,
        message: String,
    },
}

#[cfg(test)]
fn undo_request(document: u64, writers: &[Writer], label: &str, keep_mine: bool) -> Request {
    step_request(Caller::native(), document, writers, &format!("Undo Agent · {label}"), keep_mine)
}

fn step_request(
    caller: Caller,
    document: u64,
    writers: &[Writer],
    label: &str,
    keep_mine: bool,
) -> Request {
    let label = label.to_owned();
    let call = match writers {
        [writer] => HistoryCall::UndoWriter {
            writer: *writer,
            keep_mine,
            label,
        },
        _ => HistoryCall::UndoWriters {
            writers: writers.to_vec(),
            keep_mine,
            label,
        },
    };
    Request::new(caller, call).with_document(document)
}

/// The writer one Undo or Redo of a turn writes as: never the native UI's
/// own, nor an MCP session's (those count up from 1000).
fn step_writer() -> Caller {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x7000_0000);
    Caller::realm(
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        1,
        Origin::Interface,
    )
}

fn undo_result(reply: Option<Reply>) -> UndoResult {
    match reply {
        Some(Reply::Applied { changed, .. }) => UndoResult::Applied { changed },
        Some(Reply::Workspace(_)) => UndoResult::Confirm,
        Some(Reply::Throw(error)) => {
            let title = match &error {
                KernelError::Guard(message) if message.starts_with("Finish the active edit") => {
                    "Finish the active edit first"
                }
                _ => "Couldn't undo",
            };
            UndoResult::Failed {
                title,
                message: error.to_string(),
            }
        }
        _ => UndoResult::Failed {
            title: "Couldn't undo",
            message: "Couldn't undo the agent's project edits.".into(),
        },
    }
}

async fn undo_turn(
    kernel: &KernelHandle,
    project: &str,
    request: Request,
) -> UndoResult {
    let ack = kernel.call(project, request).await;
    undo_result(ack.and_then(Result::ok).map(|ack| ack.reply))
}

/// What one Undo or Redo takes back: whose steps, for which run (none for
/// an external client's turn) and the turn's label.
struct Target {
    project: String,
    document: u64,
    run: Option<String>,
    writers: Vec<Writer>,
    label: String,
}

impl Controller {
    /// Undo Agent Turn: the latest agent turn.
    pub(crate) fn undo_agent_turn(&mut self, cx: &mut Context<Self>) {
        self.take_back_turn(None, false, cx);
    }

    /// Undoes built-in run `run`'s edits (`None`: the latest agent turn's),
    /// or with `redo`, undoes the step that undid them.
    pub(crate) fn take_back_turn(&mut self, run: Option<String>, redo: bool, cx: &mut Context<Self>) {
        self.end_before_preview();
        let project = self.session.as_ref().map(|s| s.project.clone());
        let document = project
            .as_deref()
            .and_then(|id| self.kernel.published(id))
            .map(|view| view.snapshot.doc_id);
        let Some(version) = self.host.borrow_mut().begin_agent_undo(document) else {
            return;
        };
        let target = project.zip(document).and_then(|(project, document)| {
            let (run, writers, label) = if redo {
                let run = run?;
                let (writer, label) = self.mcp.run_undone(&project, document, &run)?;
                (Some(run), vec![writer], label)
            } else {
                let (run, turn) = match run {
                    Some(run) => {
                        let turn = self.mcp.run_turn(&project, document, &run)?;
                        (Some(run), turn)
                    }
                    None => {
                        let turn = self.mcp.latest_turn(&project, document)?;
                        (self.mcp.latest_builtin_run(&project, document), turn)
                    }
                };
                let label = turn
                    .writers
                    .last()
                    .map_or("Project edits", |(_, label)| label.as_str())
                    .to_owned();
                (run, turn.writers.iter().map(|(writer, _)| *writer).collect(), label)
            };
            Some(Target {
                project,
                document,
                run,
                writers,
                label,
            })
        });
        let Some(Target {
            project,
            document,
            run,
            writers,
            label,
        }) = target
        else {
            let (title, message) = if redo {
                ("Nothing to redo", "This agent turn has no undone edits to redo.")
            } else {
                ("Nothing to undo", "This agent turn has no project edits to undo.")
            };
            self.finish_agent_undo(document, version, title, message.into(), false, cx);
            return;
        };
        let (kernel, host) = (self.kernel.clone(), self.mcp.clone());
        let caller = step_writer();
        let step = format!("{} Agent · {label}", if redo { "Redo" } else { "Undo" });
        cx.spawn(async move |this, cx| {
            let is_pending = |s: &Controller| {
                s.session
                    .as_ref()
                    .is_some_and(|session| session.project == project)
                    && s.kernel
                        .published(&project)
                        .is_some_and(|view| view.snapshot.doc_id == document)
                    && s.host.borrow().agent_undo_pending(Some(document), version)
            };
            let request = |keep_mine| step_request(caller, document, &writers, &step, keep_mine);
            let mut keep_mine = false;
            let mut result = undo_turn(&kernel, &project, request(false)).await;
            if result == UndoResult::Confirm {
                let answer = this
                    .update(cx, |s, _| {
                        if !is_pending(s) {
                            return None;
                        }
                        let (question, confirm) = if redo {
                            ("Redo the rest of this agent turn and keep your changes?", "Keep Mine and Redo Rest")
                        } else {
                            ("Undo the rest of this agent turn and keep your changes?", "Keep Mine and Undo Rest")
                        };
                        Some(
                            Alert::new(
                                "You've changed things the agent edited.",
                                question,
                                vec![
                                    Button::new(confirm, true).default(),
                                    Button::new("Cancel", false).cancel(),
                                ],
                            )
                            .sheet(&s.host.borrow().window),
                        )
                    })
                    .ok()
                    .flatten();
                let Some(answer) = answer else {
                    return;
                };
                keep_mine = answer.recv().await.ok().flatten() == Some(true);
                if !keep_mine {
                    let _ = this.update(cx, |s, cx| {
                        if is_pending(s) {
                            let title = if redo { "Redo cancelled" } else { "Undo cancelled" };
                            s.finish_agent_undo(Some(document), version, title, format!("{title}."), true, cx);
                        }
                    });
                    return;
                }
                if this.update(cx, |s, _| is_pending(s)).ok() != Some(true) {
                    return;
                }
                result = undo_turn(&kernel, &project, request(true)).await;
            }
            let applied = match result {
                UndoResult::Applied { changed } => Some(changed),
                _ => None,
            };
            match (applied, redo, run.as_deref()) {
                (Some(true), true, Some(run)) => {
                    host.turn_redone(&project, document, run, caller.writer, &label);
                }
                (Some(true), false, Some(run)) => {
                    host.turn_undone(&project, document, run, caller.writer, &label);
                }
                (Some(_), false, _) => {
                    for writer in &writers {
                        host.forget_turn_writer(&project, document, *writer);
                    }
                }
                _ => {}
            }
            let (title, message, retry) = match result {
                UndoResult::Applied { changed: true } if redo => (
                    "Redone",
                    if keep_mine {
                        "Redid the agent's project edits and kept your changes."
                    } else {
                        "Redid the agent's project edits."
                    }
                    .into(),
                    false,
                ),
                UndoResult::Applied { changed: false } if redo => (
                    "Nothing to redo",
                    "This agent turn has no undone edits to redo.".into(),
                    false,
                ),
                UndoResult::Applied { changed } => {
                    if changed && keep_mine {
                        (
                            AgentStatus::UNDONE,
                            "Undid the agent's project edits and kept your changes.".into(),
                            false,
                        )
                    } else if changed {
                        (
                            AgentStatus::UNDONE,
                            "Undid the agent's project edits.".into(),
                            false,
                        )
                    } else if keep_mine {
                        (
                            "Kept your changes",
                            "No other project edits could be undone.".into(),
                            false,
                        )
                    } else {
                        (
                            "Nothing to undo",
                            "This agent turn has no project edits to undo.".into(),
                            false,
                        )
                    }
                }
                UndoResult::Failed { title, message } => (title, message, true),
                UndoResult::Confirm => (
                    "Couldn't undo",
                    "The agent's project edits could not be undone.".into(),
                    true,
                ),
            };
            let _ = this.update(cx, |s, cx| {
                if let Some(run) = &run {
                    s.change_card_settled(run, cx);
                }
                if is_pending(s) {
                    s.finish_agent_undo(Some(document), version, title, message, retry, cx);
                }
            });
        })
        .detach();
    }

    fn finish_agent_undo(
        &mut self,
        document: Option<u64>,
        version: u64,
        title: &'static str,
        message: String,
        retry: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .host
            .borrow_mut()
            .finish_agent_undo(document, version, title, retry)
        {
            self.message = message;
            cx.notify();
        }
    }
}

use gpui::{WindowKind, prelude::*, *};
use pm_shell::text::{TextEvent, TextField, TextKind};

const STEER_WIDTH: f32 = 360.;
const STEER_PAD_X: f32 = 10.;
const STEER_PAD_Y: f32 = 8.;
const STEER_MIN_HEIGHT: f32 = 48.;
const STEER_MAX_HEIGHT: f32 = 240.;
/// A press on the toolbar's `"Agent working"` pill closes the popover first
/// (outside click); the same press arriving within this window must not reopen it.
const STEER_PRESS: std::time::Duration = std::time::Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SteerToggle {
    Open,
    Close,
    Keep,
}

fn steer_toggle(open: bool, since_dismissed: Option<std::time::Duration>) -> SteerToggle {
    if open {
        SteerToggle::Close
    } else if since_dismissed.is_some_and(|d| d < STEER_PRESS) {
        SteerToggle::Keep
    } else {
        SteerToggle::Open
    }
}

fn steer_window_height(field_height: f32, max_height: f32) -> f32 {
    let ceiling = max_height.max(STEER_MIN_HEIGHT);
    (field_height + 2. * STEER_PAD_Y)
        .ceil()
        .clamp(STEER_MIN_HEIGHT, ceiling)
}

struct Steer {
    field: Entity<TextField>,
    focus: FocusHandle,
    motion: pm_shell::motion::Motion<u64>,
    _events: Subscription,
    _observe_field: Subscription,
    _activation: Subscription,
    sending: bool,
    height: f32,
    max_height: f32,
    restore_focus: std::rc::Rc<std::cell::Cell<bool>>,
    tokens: pm_design::Tokens,
}

impl Render for Steer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field_height = self.field.read(cx).composer_height(window);
        let desired = steer_window_height(field_height, self.max_height);
        if (desired - self.height).abs() >= 0.5 {
            self.height = desired;
            pm_shell::resize_from_top(window, desired, self.max_height, cx);
        }
        let kit = pm_shell::kit::Kit::new(&self.tokens, &self.motion, |s| &mut s.motion, window, cx);
        div()
            .id("agent-steer-popover")
            .size_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(6.))
            .px(px(STEER_PAD_X))
            .py(px(STEER_PAD_Y))
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key.as_str() == "escape" {
                    window.remove_window();
                }
            })
            .child(div().flex_1().min_w(px(0.)).child(self.field.clone()))
            .child(
                div().flex_none().pt(px(4.)).child(
                    kit.icon_button("agent-steer-close", "xmark", "Close", false)
                        .on_click(|_, window, _| window.remove_window()),
                ),
            )
    }
}

impl Controller {
    fn steer_open(&self, cx: &App) -> bool {
        self.builtins.steer_opening
            || self
                .builtins
                .steer_window
                .is_some_and(|handle| cx.windows().contains(&handle))
    }

    pub(crate) fn close_agent_steer(&mut self, cx: &mut Context<Self>) {
        self.builtins.steer_opening = false;
        let Some(handle) = self.builtins.steer_window.take() else {
            return;
        };
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }

    fn steer_resigned(&mut self, window_id: WindowId, cx: &mut Context<Self>) {
        let Some(handle) = self.builtins.steer_window else {
            return;
        };
        if handle.window_id() != window_id || cx.active_window() == Some(handle) {
            return;
        }
        if let Some(steer_handle) = handle.downcast::<Steer>() {
            let _ = steer_handle.update(cx, |steer, _, _| steer.restore_focus.set(false));
        }
        self.close_agent_steer(cx);
        self.builtins.steer_dismissed = Some(std::time::Instant::now());
    }

    #[allow(dead_code)]
    pub(crate) fn open_agent_steer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dismissed = self.builtins.steer_dismissed.take();
        match steer_toggle(self.steer_open(cx), dismissed.map(|at| at.elapsed())) {
            SteerToggle::Close => {
                self.close_agent_steer(cx);
                return;
            }
            SteerToggle::Keep => return,
            SteerToggle::Open => {}
        }
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let Some(thread) = runtime.agent_current_thread() else {
            return;
        };
        if !runtime.agent_status().0 {
            return;
        }
        self.builtins.steer_opening = true;
        let tokens = self.host.borrow().tokens.clone();
        let bounds = window.bounds();
        let parent = window.window_handle();
        let native = self.host.borrow().window.clone();
        let responder = native.firstResponder();
        let available_h =
            f32::from(bounds.size.height) - tokens.metrics.toolbar - tokens.metrics.gap - 24.;
        let max_height = available_h
            .min(STEER_MAX_HEIGHT)
            .max(STEER_MIN_HEIGHT);
        let initial_height = steer_window_height(tokens.metrics.hit, max_height);
        let origin = bounds.origin
            + point(
                px((f32::from(bounds.size.width) - (STEER_WIDTH + 10.)).max(8.)),
                px(tokens.metrics.toolbar + tokens.metrics.gap),
            );
        let owner = cx.entity().downgrade();
        cx.defer(move |cx| {
            let mut options = WindowOptions::new()
                .kind(WindowKind::PopUp)
                .window_bounds(Some(WindowBounds::Windowed(Bounds::new(
                    origin,
                    size(px(STEER_WIDTH), px(initial_height)),
                ))))
                .titlebar(None)
                .macos_window_background(gpui::MacosWindowBackground::Transparent);
            options.parent = Some(parent);
            let owner_store = owner.clone();
            let opened = cx.open_window(options, move |window, cx| {
                pm_shell::popover_frame(window, &tokens);
                let window_id = window.window_handle().window_id();
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    let restore_focus = std::rc::Rc::new(std::cell::Cell::new(true));
                    let field = cx.new(|cx| {
                        let mut field = TextField::new(
                            TextKind::Composer,
                            "Tell the agent",
                            "",
                            tokens.clone(),
                            window,
                            cx,
                        );
                        field.set_bare(true);
                        field.set_placeholder("Tell the agent…");
                        field.begin_editing(cx);
                        field
                    });
                    let observe_field = cx.observe(&field, |_, _, cx| cx.notify());
                    let owner_submit = owner.clone();
                    let events = cx.subscribe_in(
                        &field,
                        window,
                        move |steer: &mut Steer, _, event, window, cx| match event {
                            TextEvent::Submitted(text)
                                if !text.trim().is_empty() && !steer.sending =>
                            {
                                steer.sending = true;
                                let (runtime, thread, message, owner) = (
                                    runtime.clone(),
                                    thread.clone(),
                                    text.trim().to_owned(),
                                    owner_submit.clone(),
                                );
                                cx.spawn_in(window, async move |this, cx| {
                                    let result = cx
                                        .background_executor()
                                        .spawn(async move {
                                            let result =
                                                runtime.agent_quick_prompt(&thread, &message);
                                            if result.is_ok() {
                                                pm_mcp::coedit::record_steer(runtime.project_id());
                                            }
                                            result
                                        })
                                        .await;
                                    let succeeded = result.is_ok();
                                    let _ = owner.update(cx, |s, cx| {
                                        s.message = match result {
                                            Ok(true) => "Queued for next step".into(),
                                            Ok(false) => "Direction submitted".into(),
                                            Err(error) => error,
                                        };
                                        cx.notify();
                                    });
                                    let _ = this.update_in(cx, |steer, window, _| {
                                        steer.sending = false;
                                        if succeeded {
                                            window.remove_window();
                                        }
                                    });
                                })
                                .detach();
                            }
                            TextEvent::Changed(_) => cx.notify(),
                            TextEvent::Key("escape") | TextEvent::Cancelled => {
                                window.remove_window();
                            }
                            _ => {}
                        },
                    );
                    let owner_resign = owner.clone();
                    let activation = cx.observe_window_activation(
                        window,
                        move |_: &mut Steer, window, cx| {
                            if window.is_window_active() {
                                return;
                            }
                            let owner = owner_resign.clone();
                            cx.spawn(async move |_, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(60))
                                    .await;
                                let _ = owner
                                    .update(cx, |v, cx| v.steer_resigned(window_id, cx));
                            })
                            .detach();
                        },
                    );
                    let owner_release = owner.clone();
                    let restore_release = restore_focus.clone();
                    cx.on_release(move |_, cx| {
                        let _ = owner_release.update(cx, |s, _| {
                            if s.builtins
                                .steer_window
                                .is_some_and(|w| w.window_id() == window_id)
                            {
                                s.builtins.steer_window = None;
                            }
                            s.builtins.steer_opening = false;
                        });
                        if restore_release.get() {
                            native.makeFirstResponder(responder.as_deref());
                        }
                    })
                    .detach();
                    Steer {
                        field,
                        focus,
                        motion: pm_shell::motion::Motion::default(),
                        _events: events,
                        _observe_field: observe_field,
                        _activation: activation,
                        sending: false,
                        height: initial_height,
                        max_height,
                        restore_focus,
                        tokens: tokens.clone(),
                    }
                })
            });
            let _ = owner_store.update(cx, |s, cx| {
                s.builtins.steer_opening = false;
                if let Ok(handle) = opened
                    && let Some(prev) = s.builtins.steer_window.replace(handle.into())
                {
                    let _ = prev.update(cx, |_, w, _| w.remove_window());
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Caller, KernelError, Reply, Request, UndoResult, Writer, step_request, step_writer,
        undo_request, undo_result,
    };
    use crate::{
        mcp::{Host, Tools},
        parity_tests::{Desk, project},
    };
    use pm_mcp::transport::ToolConnection;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn recorded_turns_undo_agent_and_mcp_writers_independently() {
        let profile = tempfile::tempdir().unwrap();
        // Keep a shared layer in the stack so inserts have stable identities
        // across writers, including the first write of the test.
        let desk = Desk::new(project(vec![json!({
            "id":"base", "name":"Base", "type":"shape", "from":0, "dur":2, "on":true,
            "d":{"shape":"rect", "w":10, "h":10}
        })]));
        let kernel = desk.kernel();
        let project = &desk.session.project;
        let document = desk.published().snapshot.doc_id;
        let host = Host::new(kernel.clone(), profile.path().to_owned());
        let _changes = host.attach_window(1);
        host.bind_window(1, Some(desk.session.clone()));
        let tools = Tools::new(host.clone(), profile.path().join("exports"));
        tools.automation.lock().unwrap().agent_grants =
            Some(Arc::new(|_| Some(("builtin-run".into(), "project".into()))));
        let start = |agent| {
            let mut client = tools.connect();
            if agent {
                client.bind_agent_run("builtin-test");
            }
            client
                .dispatch("start_session", &json!({"prompt":"Test turn"}))
                .unwrap();
            client
        };
        let add = |client: &mut crate::mcp::Connection, id: &str| {
            client
                .dispatch(
                    "apply_commands",
                    &json!({
                        "commands": [{"type": "add_layer", "id": id, "layerType": "solid"}]
                    }),
                )
                .unwrap();
        };
        let finish = |client: &mut crate::mcp::Connection| {
            client
                .dispatch("finish_session", &json!({"commit":true}))
                .unwrap();
        };
        let undo = |writers: &[Writer], label: &str| {
            let reply = kernel
                .call_blocking(project, undo_request(document, writers, label, false))
                .unwrap()
                .reply;
            undo_result(Some(reply))
        };

        host.begin_builtin_turn(project, "builtin-run");
        let mut builtin = start(true);
        assert!(host.latest_turn(project, document).is_none());
        add(&mut builtin, "first");
        add(&mut builtin, "second");
        finish(&mut builtin);
        let mut verification = start(true);
        finish(&mut verification);
        let mut external = start(false);
        add(&mut external, "external");
        finish(&mut external);
        let mut repair = start(true);
        add(&mut repair, "repaired");
        finish(&mut repair);
        host.finish_builtin_turn(project, document);

        let builtin = host.latest_turn(project, document).unwrap();
        assert_eq!(builtin.writers.len(), 2);
        let writers: Vec<_> = builtin.writers.iter().map(|(writer, _)| *writer).collect();
        assert_eq!(
            undo(&writers, "Built-in edits"),
            UndoResult::Applied { changed: true }
        );
        for writer in &writers {
            host.forget_turn_writer(project, document, *writer);
        }
        assert_eq!(
            undo(&writers, "Built-in edits"),
            UndoResult::Applied { changed: false }
        );
        assert!(host.latest_turn(project, document).is_none());
        let layers: Vec<_> = desk.layers().into_iter().map(|layer| layer.id).collect();
        assert_eq!(layers, ["external", "base"]);

        let mut external = start(false);
        add(&mut external, "external-again");
        finish(&mut external);
        let external_turn = host.latest_turn(project, document).unwrap();
        let [(writer, label)] = external_turn.writers.as_slice() else {
            panic!("expected one external writer");
        };
        assert_eq!(
            undo(&[*writer], label),
            UndoResult::Applied { changed: true }
        );
        host.forget_turn_writer(project, document, *writer);
        assert!(host.latest_turn(project, document).is_none());
        assert!(host.latest_turn(project, document + 1).is_none());
        let layers: Vec<_> = desk.layers().into_iter().map(|layer| layer.id).collect();
        assert_eq!(layers, ["external", "base"]);
    }

    #[test]
    fn an_earlier_runs_card_undoes_and_redoes_its_own_step_while_a_later_run_stays() {
        let profile = tempfile::tempdir().unwrap();
        let desk = Desk::new(project(vec![json!({
            "id":"base", "name":"Base", "type":"shape", "from":0, "dur":2, "on":true,
            "d":{"shape":"rect", "w":10, "h":10}
        })]));
        let kernel = desk.kernel();
        let project = &desk.session.project;
        let document = desk.published().snapshot.doc_id;
        let host = Host::new(kernel.clone(), profile.path().to_owned());
        let _changes = host.attach_window(1);
        host.bind_window(1, Some(desk.session.clone()));
        let tools = Tools::new(host.clone(), profile.path().join("exports"));
        let run = Arc::new(std::sync::Mutex::new(String::from("run-1")));
        let granted = run.clone();
        tools.automation.lock().unwrap().agent_grants = Some(Arc::new(move |_| {
            Some((granted.lock().unwrap().clone(), "project".into()))
        }));
        let turn = |id: &str, layer: &str| {
            *run.lock().unwrap() = id.into();
            host.begin_builtin_turn(project, id);
            let mut client = tools.connect();
            client.bind_agent_run(id);
            client.dispatch("start_session", &json!({"prompt":"Test turn"})).unwrap();
            client
                .dispatch(
                    "apply_commands",
                    &json!({"commands": [{"type": "add_layer", "id": layer, "layerType": "solid"}]}),
                )
                .unwrap();
            client.dispatch("finish_session", &json!({"commit":true})).unwrap();
            host.finish_builtin_turn(project, document);
        };
        let ids = || desk.layers().into_iter().map(|layer| layer.id).collect::<Vec<_>>();
        let step = |caller: Caller, writers: &[Writer], label: &str| {
            let request = step_request(caller, document, writers, label, false);
            undo_result(Some(kernel.call_blocking(project, request).unwrap().reply))
        };
        turn("run-1", "wash");
        turn("run-2", "title");
        assert_eq!(host.latest_builtin_run(project, document).as_deref(), Some("run-2"));
        let first = host.run_turn(project, document, "run-1").expect("an earlier run keeps its writers");
        let writers: Vec<Writer> = first.writers.iter().map(|(w, _)| *w).collect();

        let undo = step_writer();
        assert_eq!(step(undo, &writers, "Undo Agent · first"), UndoResult::Applied { changed: true });
        host.turn_undone(project, document, "run-1", undo.writer, "first");
        assert!(host.run_turn(project, document, "run-1").is_none());
        assert!(host.run_turn(project, document, "run-2").is_some(), "the later run is untouched");
        assert!(!ids().contains(&"wash".to_owned()) && ids().contains(&"title".to_owned()));

        let (undo_writer, label) = host.run_undone(project, document, "run-1").unwrap();
        assert_eq!((undo_writer, label.as_str()), (undo.writer, "first"));
        let redo = step_writer();
        assert_ne!(redo.writer, undo.writer, "each step writes as its own writer");
        assert_eq!(step(redo, &[undo_writer], "Redo Agent · first"), UndoResult::Applied { changed: true });
        host.turn_redone(project, document, "run-1", redo.writer, "first");
        assert!(ids().contains(&"wash".to_owned()) && ids().contains(&"title".to_owned()));
        assert!(host.run_undone(project, document, "run-1").is_none());
        let again = host.run_turn(project, document, "run-1").unwrap();
        assert_eq!(again.writers.iter().map(|(w, _)| *w).collect::<Vec<_>>(), [redo.writer]);
        assert_eq!(
            step(step_writer(), &[redo.writer], "Undo Agent · first"),
            UndoResult::Applied { changed: true },
            "after a Redo, its Undo takes the redone step back"
        );
        assert!(!ids().contains(&"wash".to_owned()));
        assert!(ids().contains(&"title".to_owned()), "never another run's edits");
    }

    #[test]
    fn a_turns_card_reads_its_changes_from_history() {
        let profile = tempfile::tempdir().unwrap();
        let desk = Desk::new(project(vec![json!({
            "id":"base", "name":"Base", "type":"shape", "from":0, "dur":2, "on":true,
            "d":{"shape":"rect", "w":10, "h":10}
        })]));
        let kernel = desk.kernel();
        let project = &desk.session.project;
        let document = desk.published().snapshot.doc_id;
        let host = Host::new(kernel.clone(), profile.path().to_owned());
        let _changes = host.attach_window(1);
        host.bind_window(1, Some(desk.session.clone()));
        let tools = Tools::new(host.clone(), profile.path().join("exports"));
        tools.automation.lock().unwrap().agent_grants =
            Some(Arc::new(|_| Some(("run-1".into(), "project".into()))));
        host.begin_builtin_turn(project, "run-1");
        let mut client = tools.connect();
        client.bind_agent_run("run-1");
        client.dispatch("start_session", &json!({"prompt":"Test turn"})).unwrap();
        client
            .dispatch(
                "apply_commands",
                &json!({"commands": [{"type": "add_layer", "id": "wash", "layerType": "solid", "name": "Warm wash"}]}),
            )
            .unwrap();
        client.dispatch("finish_session", &json!({"commit":true})).unwrap();
        host.finish_builtin_turn(project, document);
        let turn = host.run_turn(project, document, "run-1").unwrap();
        let writers: Vec<Writer> = turn.writers.iter().map(|(w, _)| *w).collect();
        let p = desk.published();
        let before =
            crate::see_changes::read_before(&kernel, project, &p.snapshot.render_comp(), &writers).unwrap();
        let card = crate::agent_changes::card(
            "run-1",
            &turn.writers.last().unwrap().1,
            &crate::see_changes::layers(&p),
            &before,
            &Default::default(),
        )
        .expect("the turn changed the project");
        assert_eq!(card.rows.len(), 1, "{:?}", card.rows);
        assert_eq!(card.rows[0].layer_id, "wash");
        assert_eq!(card.rows[0].name, "Warm wash");
        assert_eq!(card.rows[0].kind, pm_panel_agentpanel::changes::Kind::Added);
        assert_eq!(card.rows[0].label, "violet", "a solid's swatch");
    }

    #[test]
    fn undoing_multiple_writers_checks_conflicts_before_changing_anything() {
        use pm_kernel::{Call, Command, Origin, WriteBody, commands::comps::CompPatch};

        let desk = Desk::new(project(vec![json!({
            "id":"a", "name":"Shape", "type":"shape", "from":0, "dur":2, "on":true,
            "p":{"opacity":{"v":100, "kf":[]}}, "d":{"shape":"rect", "w":10, "h":10}
        })]));
        let kernel = desk.kernel();
        let project = &desk.session.project;
        let document = desk.published().snapshot.doc_id;
        let first = Caller::realm(1_200, 1, Origin::Agent);
        let repair = Caller::realm(1_201, 1, Origin::Mcp);
        let rename = |caller, name: &str| {
            let request = Request::new(
                caller,
                Call::Transact {
                    label: Some("Rename layer".into()),
                    body: WriteBody::Commands(vec![Command::SetLayerName {
                        layer_id: "a".into(),
                        name: name.into(),
                    }]),
                    expected_revision: None,
                },
            );
            assert!(matches!(
                kernel.call_blocking(project, request).unwrap().reply,
                Reply::Applied { changed: true, .. }
            ));
        };
        rename(first, "Agent rename");
        rename(Caller::native(), "Keep my name");
        let set_background = Request::new(
            repair,
            Call::Transact {
                label: Some("Change background".into()),
                body: WriteBody::Commands(vec![
                    pm_kernel::CompCommand::Set {
                        patch: Box::new(CompPatch {
                            background: Some("#123456".into()),
                            ..Default::default()
                        }),
                    }
                    .into(),
                ]),
                expected_revision: None,
            },
        );
        assert!(matches!(
            kernel.call_blocking(project, set_background).unwrap().reply,
            Reply::Applied { changed: true, .. }
        ));
        let revision = desk.published().revision();
        let before = desk.document();
        let undo = |keep_mine| {
            let writers = [first.writer, repair.writer];
            let request = undo_request(document, &writers, "Agent edits", keep_mine);
            undo_result(Some(kernel.call_blocking(project, request).unwrap().reply))
        };

        assert_eq!(undo(false), UndoResult::Confirm);
        assert_eq!(desk.published().revision(), revision);
        assert_eq!(desk.document(), before);
        assert_eq!(undo(true), UndoResult::Applied { changed: true });
        let model = pm_model::canonical::realize_project(desk.document());
        let after: serde_json::Value =
            serde_json::from_str(&pm_model::json::to_canonical_string(&model)).unwrap();
        assert_eq!(after["layers"][0]["name"], "Keep my name");
        assert_eq!(after["bg"], "#000000");
    }

    #[test]
    fn active_edit_refusal_has_actionable_feedback() {
        assert_eq!(
            undo_result(Some(Reply::Throw(KernelError::Guard(
                "Finish the active edit before Undo Agent Turn".into()
            )))),
            UndoResult::Failed {
                title: "Finish the active edit first",
                message: "Finish the active edit before Undo Agent Turn".into(),
            }
        );
    }

    #[test]
    fn steer_toggle_closes_open_and_suppresses_same_click_reopen() {
        use super::{SteerToggle, steer_toggle};
        use std::time::Duration;

        assert_eq!(steer_toggle(true, None), SteerToggle::Close);
        assert_eq!(steer_toggle(false, None), SteerToggle::Open);
        assert_eq!(
            steer_toggle(false, Some(Duration::from_millis(80))),
            SteerToggle::Keep,
            "the same toolbar click that dismissed the popover must not reopen it"
        );
        assert_eq!(
            steer_toggle(false, Some(Duration::from_secs(2))),
            SteerToggle::Open,
            "a later click reopens it cleanly"
        );
    }

    /// A desk with one layer, its MCP host and tools, granting each client
    /// the run it is bound to.
    struct Turns {
        _profile: tempfile::TempDir,
        _changes: async_channel::Receiver<()>,
        desk: Desk,
        host: Arc<Host>,
        tools: Tools,
        document: u64,
    }
    impl Turns {
        fn new() -> Self {
            Self::with(project(vec![json!({
                "id":"base", "name":"Base", "type":"shape", "from":0, "dur":2, "on":true,
                "d":{"shape":"rect", "w":10, "h":10}
            })]))
        }
        fn with(document: serde_json::Value) -> Self {
            let profile = tempfile::tempdir().unwrap();
            let desk = Desk::new(document);
            let document = desk.published().snapshot.doc_id;
            let host = Host::new(desk.kernel(), profile.path().to_owned());
            let changes = host.attach_window(1);
            host.bind_window(1, Some(desk.session.clone()));
            let tools = Tools::new(host.clone(), profile.path().join("exports"));
            tools.automation.lock().unwrap().agent_grants =
                Some(Arc::new(|run: &str| Some((run.to_owned(), "project".into()))));
            Self { _profile: profile, _changes: changes, desk, host, tools, document }
        }
        fn project(&self) -> &str {
            &self.desk.session.project
        }
        /// One connection of run `run` adds layer `layer`.
        fn write(&self, run: &str, layer: &str) {
            let mut client = self.tools.connect();
            client.bind_agent_run(run);
            client.dispatch("start_session", &json!({"prompt":"Test turn"})).unwrap();
            client
                .dispatch(
                    "apply_commands",
                    &json!({"commands": [{"type": "add_layer", "id": layer, "layerType": "solid"}]}),
                )
                .unwrap();
            client.dispatch("finish_session", &json!({"commit":true})).unwrap();
        }
        fn turn(&self, run: &str, layer: &str) {
            self.host.begin_builtin_turn(self.project(), run);
            self.write(run, layer);
            self.host.finish_builtin_turn(self.project(), self.document);
            let depth = self.desk.published().history.applied;
            self.host.note_run_depth(self.project(), self.document, run, depth);
        }
        fn ids(&self) -> Vec<String> {
            self.desk.layers().into_iter().map(|layer| layer.id).collect()
        }
        fn writers(&self, run: &str) -> Vec<Writer> {
            self.host
                .run_turn(self.project(), self.document, run)
                .map(|t| t.writers.iter().map(|(w, _)| *w).collect())
                .unwrap_or_default()
        }
        fn history(&self, call: pm_kernel::HistoryCall) {
            self.desk.kernel().call_blocking(self.project(), Request::new(Caller::native(), call)).unwrap();
        }
        /// The card's view of run `run` after history moved (settled into
        /// the host): its edits in, Undo, Redo, and whether those are
        /// history's Redo.
        fn settle(&self, run: &str) -> (bool, bool, bool, bool) {
            let kernel = self.desk.kernel();
            let frames = self.host.run_frames(self.project(), self.document, run);
            let s = crate::agent_changes::standing(
                &frames,
                |w| crate::agent_changes::holds(&kernel, self.project(), w),
                &self.desk.published().history,
            );
            self.host.settle_run(self.project(), self.document, run, s.settle);
            (s.applied, s.can_undo, s.can_redo, s.by_redo)
        }
    }

    #[test]
    fn before_ends_ahead_of_a_save_so_the_rollback_never_reaches_history() {
        use crate::agent_changes::{ends_preview, hold_before, release_before};
        use pm_kernel::{Call, HistoryCall, SelectionCall};

        let t = Turns::new();
        t.turn("run-1", "wash");
        let kernel = t.desk.kernel();
        let writers = t.writers("run-1");
        let wash = || t.ids().contains(&"wash".to_owned());

        for call in [
            Call::History(HistoryCall::Seal),
            Call::History(HistoryCall::EditorUndo { seal_left_open: true }),
            Call::History(HistoryCall::Redo),
        ] {
            assert!(ends_preview(&call), "{call:?} ends Before first");
        }
        assert!(!ends_preview(&Call::History(HistoryCall::TurnBefore { writers: vec![] })));
        assert!(!ends_preview(&Call::Selection(SelectionCall::Preview(vec![]))));

        // A save ends Before first: its cancel is sent ahead of the seal.
        let held = hold_before(&kernel, &t.desk.published(), t.project(), &writers).unwrap();
        assert!(!wash(), "Before shows the project as it was");
        let released = release_before(&kernel, held);
        t.history(HistoryCall::Seal);
        released.join().unwrap();
        assert!(wash(), "the save keeps the turn's edits");
        t.history(HistoryCall::Undo);
        assert!(!wash(), "the top step is still the turn's: no Before step was recorded");
        t.history(HistoryCall::Redo);
        assert!(wash());

        // A seal no guard saw first takes Before into history; ending the
        // pass then takes exactly that step back.
        let held = hold_before(&kernel, &t.desk.published(), t.project(), &writers).unwrap();
        t.history(HistoryCall::Seal);
        assert!(!wash(), "sealed, the rollback is a step");
        release_before(&kernel, held).join().unwrap();
        assert!(wash(), "and is taken back as soon as the pass ends");
    }

    #[test]
    fn a_run_that_writes_after_a_later_run_began_keeps_its_own_card() {
        use crate::agent_changes::ended;
        use std::collections::BTreeSet;

        let set = |runs: &[&str]| runs.iter().map(|r| r.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(ended(&set(&["run-1", "run-2"]), &set(&["run-2"])), ["run-1"], "a background run's own end");
        assert_eq!(ended(&set(&["run-1"]), &set(&["run-2"])), ["run-1"], "a queued run starting in the same look");
        assert!(ended(&set(&["run-1"]), &set(&["run-1"])).is_empty());

        let t = Turns::new();
        t.host.begin_builtin_turn(t.project(), "run-1");
        t.write("run-1", "wash");
        t.host.begin_builtin_turn(t.project(), "run-2");
        t.write("run-2", "title");
        t.write("run-1", "glow");
        assert_eq!(t.writers("run-1").len(), 2, "run-1's later connection is its own");
        assert_eq!(t.writers("run-2").len(), 1, "never another run's");
        let p = t.desk.published();
        let order = t.host.writer_order(t.project(), t.document);
        let card = |run: &str| {
            let card = crate::agent_changes::read_card(
                &t.desk.kernel(),
                t.project(),
                &p,
                run,
                "x",
                &t.writers(run),
                &order,
                &Default::default(),
            )
            .unwrap();
            let mut ids: Vec<String> = card.rows.into_iter().map(|r| r.layer_id).collect();
            ids.sort();
            ids
        };
        assert_eq!(card("run-1"), ["glow", "wash"]);
        assert_eq!(card("run-2"), ["title"]);
    }

    #[test]
    fn an_edit_to_an_existing_layer_is_a_changed_row_and_another_writers_edit_is_not() {
        use pm_kernel::{Call, Command, WriteBody};
        use pm_panel_agentpanel::changes::Kind;
        let layer = |id: &str, name: &str| {
            json!({"id":id, "name":name, "type":"shape", "from":0, "dur":2, "on":true,
                "p":{"opacity":{"v":100, "kf":[]}}, "d":{"shape":"rect", "w":10, "h":10}})
        };
        let t = Turns::with(project(vec![layer("base", "Base"), layer("keep", "Keep")]));
        t.host.begin_builtin_turn(t.project(), "run-1");
        let mut client = t.tools.connect();
        client.bind_agent_run("run-1");
        client.dispatch("start_session", &json!({"prompt":"Test turn"})).unwrap();
        client
            .dispatch(
                "apply_commands",
                &json!({"commands": [{"type":"set_property", "target":"base", "path":"opacity", "value":40}]}),
            )
            .unwrap();
        client.dispatch("finish_session", &json!({"commit":true})).unwrap();
        let rename = Request::new(
            Caller::native(),
            Call::Transact {
                label: Some("Rename layer".into()),
                body: WriteBody::Commands(vec![Command::SetLayerName {
                    layer_id: "keep".into(),
                    name: "Mine".into(),
                }]),
                expected_revision: None,
            },
        );
        t.desk.kernel().call_blocking(t.project(), rename).unwrap();
        t.write("run-1", "wash");
        t.host.finish_builtin_turn(t.project(), t.document);

        let p = t.desk.published();
        let writers = t.writers("run-1");
        let before =
            crate::see_changes::read_before(&t.desk.kernel(), t.project(), &p.snapshot.render_comp(), &writers)
                .unwrap();
        let mut touched: Vec<&str> = before.touched.iter().map(String::as_str).collect();
        touched.sort();
        assert_eq!(touched, ["base", "wash"], "the turn's own layers, by id");

        let order = t.host.writer_order(t.project(), t.document);
        let card = crate::agent_changes::read_card(
            &t.desk.kernel(),
            t.project(),
            &p,
            "run-1",
            "x",
            &writers,
            &order,
            &Default::default(),
        )
        .expect("the turn changed the project");
        let rows: Vec<(&str, Kind, &[String])> =
            card.rows.iter().map(|r| (r.layer_id.as_str(), r.kind, r.lines.as_slice())).collect();
        assert_eq!(rows.len(), 2, "the person's rename is not the turn's: {rows:?}");
        let base = rows.iter().find(|r| r.0 == "base").expect("the edited layer is listed");
        assert_eq!(base.1, Kind::Changed, "{rows:?}");
        assert!(base.2.iter().any(|l| l.starts_with("Opacity")), "{rows:?}");
        let wash = rows.iter().find(|r| r.0 == "wash").expect("the added layer is listed");
        assert_eq!(wash.1, Kind::Added);
    }

    #[test]
    fn ordinary_undo_and_redo_after_a_cards_undo_move_the_card_with_them() {
        use pm_kernel::HistoryCall;

        let t = Turns::new();
        t.turn("run-1", "wash");
        let wash = || t.ids().contains(&"wash".to_owned());
        let (project, document) = (t.project(), t.document);
        // (edits in, Undo, Redo, by history's Redo)
        assert_eq!(t.settle("run-1"), (true, true, false, false), "a turn's edits are in");

        let undo = step_writer();
        let request = step_request(undo, document, &t.writers("run-1"), "Undo Agent · wash", false);
        t.desk.kernel().call_blocking(project, request).unwrap();
        t.host.turn_undone(project, document, "run-1", undo.writer, "wash");
        assert!(!wash());
        assert_eq!(t.settle("run-1"), (false, false, true, false), "the card's Undo: undone, with Redo");

        t.history(HistoryCall::EditorUndo { seal_left_open: true });
        assert!(wash(), "⌘Z takes the card's Undo back");
        assert_eq!(
            t.settle("run-1"),
            (true, true, false, true),
            "the card reads applied again; its Undo is history's Redo of that step"
        );

        t.history(HistoryCall::Redo);
        assert!(!wash(), "the card's Undo (⇧⌘Z) redoes its Undo step");
        assert_eq!(t.settle("run-1"), (false, false, true, false));
        let (writer, _) = t.host.run_undone(project, document, "run-1").expect("its Redo is back");
        assert_eq!(writer, undo.writer);

        let redo = step_writer();
        let request = step_request(redo, document, &[writer], "Redo Agent · wash", false);
        t.desk.kernel().call_blocking(project, request).unwrap();
        t.host.turn_redone(project, document, "run-1", redo.writer, "wash");
        assert!(wash());
        assert_eq!(t.settle("run-1"), (true, true, false, false), "the card's Redo");

        t.history(HistoryCall::EditorUndo { seal_left_open: true });
        assert!(!wash(), "⌘Z takes the card's Redo back");
        assert_eq!(t.settle("run-1"), (false, false, true, true), "undone again, its Redo history's");
        t.history(HistoryCall::Redo);
        assert!(wash());
        assert_eq!(t.settle("run-1"), (true, true, false, false));

        let t = Turns::new();
        t.turn("run-1", "glow");
        t.history(HistoryCall::EditorUndo { seal_left_open: true });
        assert!(!t.ids().contains(&"glow".to_owned()));
        assert_eq!(
            t.settle("run-1"),
            (false, false, false, false),
            "⌘Z of the turn itself: out, nothing for the card to take"
        );
        t.history(HistoryCall::Redo);
        assert_eq!(t.settle("run-1"), (true, true, false, false), "and ⇧⌘Z brings back its Undo");
        t.history(HistoryCall::EditorUndo { seal_left_open: true });
        t.write("run-2", "other");
        assert_eq!(
            t.settle("run-1"),
            (false, false, false, false),
            "a new edit after ⌘Z: the turn's edits stay out"
        );
    }

    #[test]
    fn review_cuts_before_ends_ahead_of_a_save_so_the_restore_never_reaches_history() {
        use crate::agent_changes::release_before;
        use crate::cut_review::{find, hold_restored, realized};
        use pm_kernel::HistoryCall;

        let mut document = project(vec![]);
        document["dur"] = json!(20);
        document["assets"] = json!({"a":{"id":"a","name":"Synthetic talk","kind":"video","dur":30,
            "w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}});
        let t = Turns::with(document);
        let mut client = t.tools.connect();
        client.bind_agent_run("run-1");
        client.dispatch("start_session", &json!({"prompt":"Test turn"})).unwrap();
        client
            .dispatch(
                "apply_commands",
                &json!({"commands":[{"type":"add_layer","id":"clip","layerType":"video","name":"Talk",
                    "from":0,"duration":10,"content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}}]}),
            )
            .unwrap();
        client
            .dispatch("edit_video", &json!({"operation":"cut","layerId":"clip","ranges":[[2.0, 3.0]],
                "notes":[{"kind":"filler","reason":"um","words":"um"}]}))
            .unwrap();
        client.dispatch("finish_session", &json!({"commit":true})).unwrap();
        let kernel = t.desk.kernel();
        let doc = realized(&t.desk.published()).unwrap();
        let cuts = pm_mcp::cut_review::list(&doc);
        assert_eq!(cuts.len(), 1, "{cuts:?}");
        let id = cuts[0]["id"].as_str().unwrap().to_owned();
        let cut = || realized(&t.desk.published()).and_then(|doc| find(&doc, &id)).is_some();
        assert!(cut());

        let held = hold_restored(&kernel, &t.desk.published(), t.project(), &id).unwrap();
        assert!(!cut(), "Before plays the passage restored");
        let released = release_before(&kernel, held);
        t.history(HistoryCall::Seal);
        released.join().unwrap();
        assert!(cut(), "the save keeps the cut");
        t.history(HistoryCall::Undo);
        assert!(!cut(), "the top step is the agent's own: no Before step was recorded");
        t.history(HistoryCall::Redo);
        assert!(cut());

        let held = hold_restored(&kernel, &t.desk.published(), t.project(), &id).unwrap();
        t.history(HistoryCall::Seal);
        assert!(!cut(), "sealed, the restore is a step");
        release_before(&kernel, held).join().unwrap();
        assert!(cut(), "and is taken back as soon as Before ends");
    }

    #[test]
    fn steer_window_height_grows_with_field_and_clamps_to_ceiling() {
        use super::{STEER_MIN_HEIGHT, STEER_PAD_Y, steer_window_height};

        assert_eq!(steer_window_height(20., 240.), STEER_MIN_HEIGHT);
        assert_eq!(
            steer_window_height(72., 240.),
            (72. + 2. * STEER_PAD_Y).ceil()
        );
        assert_eq!(steer_window_height(300., 240.), 240.);
        assert_eq!(steer_window_height(100., 30.), STEER_MIN_HEIGHT);
    }
}
