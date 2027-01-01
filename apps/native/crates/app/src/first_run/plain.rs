//! The way in without the Mac's stage and Welcome window: the library opens and
//! Home follows. A library that doesn't open says why in a small window.
use super::*;
use gpui::{prelude::*, *};
use pm_shell::welcome::Frame;
use pm_shell::{
    kit::{Button as Push, Kit, Recipes},
    motion::Motion,
    tokens,
};

pub fn gate(
    plan: Plan,
    kernel: pm_kernel::KernelHandle,
    tools: crate::mcp::Tools,
    server: Server,
) -> pm_shell::Gate {
    Box::new(move |finish, cx| {
        let library = Library {
            plan,
            kernel,
            tools,
            server,
            attached: Default::default(),
            handing_over: Default::default(),
            agent_wait: pm_mcp::transport::HANDOFF_WAIT,
            opening: Default::default(),
        };
        let mut flow = Flow::new(library.plan.clone());
        let effects = flow.enter();
        Rc::new(Opening {
            library,
            finish,
            flow: RefCell::new(flow),
            window: Default::default(),
        })
        .apply(effects, cx);
    })
}

/// No Welcome window here. Show the shared entry frames only while waiting
/// for a handoff or when opening the library failed.
struct Opening {
    library: Library,
    finish: pm_shell::Finish,
    flow: RefCell<Flow>,
    window: std::cell::Cell<Option<WindowHandle<Waiting>>>,
}
impl Opening {
    fn apply(self: &Rc<Self>, effects: Vec<Effect>, cx: &mut App) {
        for effect in effects {
            match effect {
                Effect::Enter(_) => self.enter(cx),
                Effect::StopAgent => self.library.stop_agent(),
                Effect::Quit => cx.quit(),
                _ => unreachable!("library entry"),
            }
        }
    }

    fn enter(self: &Rc<Self>, cx: &mut App) {
        let work = cx.background_executor().spawn({
            let library = self.library.clone();
            async move { library.open(None) }
        });
        let opening = self.clone();
        let watch = cx.spawn(async move |cx| {
            let mut waiting = false;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let busy = opening.library.handing_over.load(Ordering::Acquire);
                if busy != waiting {
                    waiting = busy;
                    if busy {
                        opening.flow.borrow_mut().waiting_for_agent();
                    } else {
                        opening.flow.borrow_mut().agent_let_go();
                    }
                    cx.update(|cx| opening.show(cx));
                }
            }
        });
        let opening = self.clone();
        cx.spawn(async move |cx| {
            let result = work.await;
            drop(watch);
            cx.update(|cx| match result {
                Ok(opened) => {
                    let log = crate::error_log::shared(cx);
                    if opened.later_failed {
                        log.borrow_mut().tell("Library", LATER_FAILED);
                    }
                    crate::telemetry::welcome_finished();
                    request::set_onboarding_up(false);
                    opening.flow.borrow_mut().entered();
                    (opening.finish)(cx);
                    if let Some(window) = opening.window.take() {
                        crate::alert::end_sheet(&AnyWindowHandle::from(window).into());
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                    if opened.media {
                        opening.library.finish_media(log, cx);
                    }
                }
                Err(error) => {
                    let effects = if error.is::<AgentWorking>() {
                        opening.flow.borrow_mut().agent_still_working()
                    } else {
                        let details = format!("{error:#}");
                        crate::error_log::shared(cx)
                            .borrow_mut()
                            .push("Library", &details);
                        opening.flow.borrow_mut().enter_failed(details)
                    };
                    opening.apply(effects, cx);
                    opening.show(cx);
                }
            });
        })
        .detach();
    }

    fn show(self: &Rc<Self>, cx: &mut App) {
        if let Some(handle) = self.window.get() {
            if self.flow.borrow().stop != Some(StopAgent::Asked) {
                crate::alert::end_sheet(&AnyWindowHandle::from(handle).into());
                let _ = handle.update(cx, |v, _, cx| v.refresh(cx));
            }
            return;
        }
        let opening = self.clone();
        let m = tokens().metrics;
        let bounds = Bounds::centered(
            None,
            size(px(m.sheet_width_wide), px(m.sheet_width_wide * 0.75)),
            cx,
        );
        let opened = cx.open_window(
            WindowOptions::new()
                .titlebar(Some(TitlebarOptions {
                    title: Some(pm_environment::NAME.into()),
                    ..Default::default()
                }))
                .window_bounds(Some(WindowBounds::Windowed(bounds))),
            move |window, cx| {
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                cx.new(|_| Waiting {
                    frame: opening.flow.borrow().frame(),
                    opening: opening.clone(),
                    motion: Motion::default(),
                })
            },
        );
        match opened {
            Ok(handle) => self.window.set(Some(handle)),
            Err(_) => cx.quit(),
        }
    }
}

fn question(frame: Frame) -> crate::alert::Alert<String> {
    let mut buttons = Vec::new();
    let default = frame.default_action();
    for button in frame.buttons.iter().rev() {
        let action = crate::alert::Button::new(button.label.clone(), button.id.clone());
        buttons.push(if Some(button.id.as_str()) == default {
            action.default().cancel()
        } else {
            action.destructive()
        });
    }
    crate::alert::Alert::new(frame.title, frame.line, buttons)
}

struct Waiting {
    frame: Frame,
    opening: Rc<Opening>,
    motion: Motion<u64>,
}
impl Waiting {
    fn motion(&mut self) -> &mut Motion<u64> {
        &mut self.motion
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.frame = self.opening.flow.borrow().frame();
        cx.notify();
    }
    fn act(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if crate::alert::sheet_shown(&window.window_handle().into()) {
            return;
        }
        let opening = self.opening.clone();
        let effects = opening.flow.borrow_mut().action(id);
        if opening.flow.borrow().stop == Some(StopAgent::Asked) {
            let answer =
                question(opening.flow.borrow().frame()).sheet(&window.window_handle().into());
            cx.spawn(async move |this, cx| {
                if let Ok(Some(id)) = answer.recv().await {
                    let _ = this.update(cx, |this, cx| {
                        let effects = this.opening.flow.borrow_mut().action(&id);
                        this.opening.apply(effects, cx);
                        this.refresh(cx);
                    });
                }
            })
            .detach();
        } else {
            opening.apply(effects, cx);
            self.refresh(cx);
        }
    }
}
impl Render for Waiting {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let t = tokens();
        let kit = Kit::new(&t, &self.motion, Self::motion, window, cx);
        let frame = &self.frame;
        let icon = if frame.details.is_some() {
            "exclamationmark.triangle.fill"
        } else {
            "clock"
        };
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.space.lg))
            .child(kit.empty_state(icon, &frame.title, &frame.line))
            .children(frame.details.iter().chain(frame.status.iter()).map(|text| {
                div()
                    .text_role(&t, pm_design::Text::Caption)
                    .text_color(rgb(t.colors.muted))
                    .child(text.clone())
            }));
        let buttons = frame
            .buttons
            .iter()
            .map(|button| {
                let id = button.id.clone();
                let style = if frame.default_action() == Some(&id) {
                    Push::Primary
                } else {
                    Push::Neutral
                };
                kit.button(id.clone(), button.label.clone(), style, None, None)
                    .on_click(cx.listener(move |v, _, window, cx| v.act(&id, window, cx)))
                    .into_any_element()
            })
            .collect();
        kit.utility_window(&frame.title, [0.; 2], body.into_any_element(), buttons)
    }
}

#[::core::prelude::v1::test]
fn the_drawn_question_keeps_waiting_on_return_or_escape() {
    let mut flow = Flow::new(Plan::resolve(Some("isolated".into()), None, None).unwrap());
    flow.enter();
    flow.waiting_for_agent();
    flow.action("stop_agent");
    let ask = question(flow.frame());
    let wait = &ask.buttons[0];
    assert_eq!(wait.action, "keep_waiting");
    assert!(wait.default && !wait.destructive);
    assert_eq!(wait.key, crate::alert::Key::Escape);
    let stop = &ask.buttons[1];
    assert_eq!(stop.action, "stop_and_open");
    assert!(stop.destructive && !stop.default);
    assert!(flow.action(&wait.action).is_empty());
    flow.agent_still_working();
    flow.action("stop_agent");
    assert_eq!(question(flow.frame()), ask);
    assert_eq!(
        flow.action(&stop.action),
        vec![Effect::Enter(None), Effect::StopAgent]
    );
}
