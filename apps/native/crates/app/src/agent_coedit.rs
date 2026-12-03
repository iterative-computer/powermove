//! Explicit turn undo, with the user's changes retained after confirmation.
use crate::{
    alert::{Alert, Button},
    session::Controller,
};
use gpui::Context;
use pm_kernel::{Caller, HistoryCall, KernelError, KernelHandle, Reply, Request, Writer};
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

fn undo_request(document: u64, writers: &[Writer], label: &str, keep_mine: bool) -> Request {
    let label = format!("Undo Agent · {label}");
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
    Request::new(Caller::native(), call).with_document(document)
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
    document: u64,
    writers: &[Writer],
    label: &str,
    keep_mine: bool,
) -> UndoResult {
    let ack = kernel
        .call(project, undo_request(document, writers, label, keep_mine))
        .await;
    undo_result(ack.and_then(Result::ok).map(|ack| ack.reply))
}

impl Controller {
    pub(crate) fn undo_agent_turn(&mut self, cx: &mut Context<Self>) {
        let project = self.session.as_ref().map(|s| s.project.clone());
        let document = project
            .as_deref()
            .and_then(|id| self.kernel.published(id))
            .map(|view| view.snapshot.doc_id);
        let Some(version) = self.host.borrow_mut().begin_agent_undo(document) else {
            return;
        };
        let Some((project, document, turn)) = project
            .zip(document)
            .and_then(|(id, doc)| self.mcp.latest_turn(&id, doc).map(|turn| (id, doc, turn)))
        else {
            self.finish_agent_undo(
                document,
                version,
                "Nothing to undo",
                "This agent turn has no project edits to undo.".into(),
                false,
                cx,
            );
            return;
        };
        let (kernel, host) = (self.kernel.clone(), self.mcp.clone());
        let writers: Vec<_> = turn.writers.iter().map(|(writer, _)| *writer).collect();
        let label = turn
            .writers
            .last()
            .map_or("Project edits", |(_, label)| label.as_str())
            .to_owned();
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
            let mut keep_mine = false;
            let mut result = undo_turn(&kernel, &project, document, &writers, &label, false).await;
            if result == UndoResult::Confirm {
                let answer = this
                    .update(cx, |s, _| {
                        if !is_pending(s) {
                            return None;
                        }
                        Some(
                            Alert::new(
                                "You've changed things the agent edited.",
                                "Undo the rest of this agent turn and keep your changes?",
                                vec![
                                    Button::new("Keep Mine and Undo Rest", true).default(),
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
                            s.finish_agent_undo(
                                Some(document),
                                version,
                                "Undo cancelled",
                                "Undo cancelled.".into(),
                                true,
                                cx,
                            );
                        }
                    });
                    return;
                }
                if this.update(cx, |s, _| is_pending(s)).ok() != Some(true) {
                    return;
                }
                result = undo_turn(&kernel, &project, document, &writers, &label, true).await;
            }
            let (title, message, retry) = match result {
                UndoResult::Applied { changed } => {
                    for writer in writers {
                        host.forget_turn_writer(&project, document, writer);
                    }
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
    use super::{Caller, KernelError, Reply, Request, UndoResult, Writer, undo_request, undo_result};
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
