//! The way in without the Mac's stage and Welcome window: the library opens and
//! Home follows. A library that doesn't open says why in a small window.
use super::*;
use gpui::{prelude::*, *};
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
            // No window here says that an agent is waited for: the one that
            // says why, and tries again, comes soon.
            agent_wait: SETUP_AGENT_WAIT,
            opening: Default::default(),
        };
        enter(library, finish, None, cx);
    })
}
/// Opens the library off the main thread, then the app. `failed`: the window of
/// the attempt before, which goes once the app's own is up.
fn enter(
    library: Library,
    finish: pm_shell::Finish,
    failed: Option<WindowHandle<Failed>>,
    cx: &mut App,
) {
    let work = cx.background_executor().spawn({
        let library = library.clone();
        async move { library.open(None) }
    });
    cx.spawn(async move |cx| {
        let result = work.await;
        cx.update(|cx| match result {
            Ok(opened) => {
                let log = crate::error_log::shared(cx);
                if opened.later_failed {
                    log.borrow_mut().tell("Library", LATER_FAILED);
                }
                crate::telemetry::welcome_finished();
                request::set_onboarding_up(false);
                finish(cx);
                if let Some(window) = failed {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
                if opened.media {
                    library.finish_media(log, cx);
                }
            }
            Err(error) => {
                let details = format!("{error:#}");
                eprintln!("The library didn’t open: {details}");
                // An agent at work is no failure of the library.
                if !error.is::<AgentWorking>() {
                    crate::error_log::shared(cx)
                        .borrow_mut()
                        .push("Library", &details);
                }
                Failed::show(library, finish, failed, details, cx);
            }
        });
    })
    .detach();
}
/// “Your library couldn’t open”, with the reason, Quit and Try Again.
struct Failed {
    library: Library,
    finish: pm_shell::Finish,
    details: String,
    trying: bool,
    motion: Motion<u64>,
}
impl Failed {
    fn show(
        library: Library,
        finish: pm_shell::Finish,
        open: Option<WindowHandle<Self>>,
        details: String,
        cx: &mut App,
    ) {
        if let Some(window) = open {
            let _ = window.update(cx, |v, _, cx| {
                v.details = details;
                v.trying = false;
                cx.notify();
            });
            return;
        }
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
                cx.new(|_| Self {
                    library,
                    finish,
                    details,
                    trying: false,
                    motion: Motion::default(),
                })
            },
        );
        if opened.is_err() {
            cx.quit();
        }
    }
    fn motion(&mut self) -> &mut Motion<u64> {
        &mut self.motion
    }
}
impl Render for Failed {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let t = tokens();
        let kit = Kit::new(&t, &self.motion, Self::motion, window, cx);
        let frame = library_failed_frame(&self.details);
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.space.lg))
            .child(kit.empty_state("exclamationmark.triangle.fill", &frame.title, &frame.line))
            .child(
                div()
                    .text_role(&t, pm_design::Text::Caption)
                    .text_color(rgb(t.colors.muted))
                    .child(self.details.clone()),
            );
        let quit = kit
            .button("quit", "Quit Powermove", Push::Neutral, None, None)
            .on_click(|_, _, cx| cx.quit());
        let again = kit
            .button("try_again", "Try Again", Push::Primary, None, None)
            .on_click(cx.listener(|v, _, window, cx| {
                if !std::mem::replace(&mut v.trying, true) {
                    let this = window.window_handle().downcast();
                    enter(v.library.clone(), v.finish.clone(), this, cx);
                }
            }));
        kit.utility_window(
            &frame.title,
            body.into_any_element(),
            vec![quit.into_any_element(), again.into_any_element()],
        )
    }
}
