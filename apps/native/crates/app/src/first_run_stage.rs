//! The first run on the stage (`pm_shell::stage`): the intro, then the
//! first-run steps in the Welcome window (drawn by the wave, then a real
//! window on the same rectangle, as the stage's lights go down and the stage
//! leaves), then the hand-off into the app. Also the intro replayed from Help
//! and `--replay-onboarding`.
use gpui::{AnyWindowHandle, AppContext, Bounds, Entity, WindowHandle};
use pm_shell::{
    stage::{
        CueSheet, Stage, StageEvent,
        native_window::{self, OnClose},
    },
    welcome::{Button, Frame},
    welcome_view::{OnAction, WelcomeView},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// The stage, the card on it, and the real Welcome window once it is live.
#[derive(Clone)]
pub struct StageWindow {
    pub window: WindowHandle<Stage>,
    stage: Entity<Stage>,
    card: Rc<RefCell<Entity<WelcomeView>>>,
    on_action: OnAction,
    native: Rc<RefCell<Option<AnyWindowHandle>>>,
    /// Hand-off has started: no late `WindowLive` event may open a new native
    /// Welcome window, and repeated hand-offs are ignored.
    handed_off: Rc<Cell<bool>>,
    /// The stage window has been removed (its lights went out, or the
    /// hand-off's safety net): never removed twice.
    stage_gone: Rc<Cell<bool>>,
    /// The window's close button quits (the first run); else it hands off
    /// (the intro replayed).
    quits: bool,
}
impl StageWindow {
    /// The window the person works in: the real Welcome window once live.
    pub fn activate(&self, cx: &mut gpui::App) {
        let native = *self.native.borrow();
        let _ = match native {
            Some(native) => native.update(cx, |_, window, _| window.activate()),
            None => self.window.update(cx, |_, window, _| window.activate()),
        };
    }
    /// The wave has drawn the window: the Welcome moves into a real window
    /// on the same rectangle, with a card of its own.
    fn go_native(&self, stage: Entity<Stage>, cx: &mut gpui::App) {
        if self.handed_off.get() || self.native.borrow().is_some() {
            return;
        }
        let Ok((bounds, stage_ns)) = self.window.update(cx, |s, window, _| {
            let screen = window.bounds();
            let rect = s.welcome_rect(screen.size);
            (
                Bounds::new(screen.origin + rect.origin, rect.size),
                native_window::ns_window(window),
            )
        }) else {
            return;
        };
        let (frame, tokens) = {
            let card = self.card.borrow();
            let card = card.read(cx);
            (card.frame.clone(), card.tokens.clone())
        };
        let on_action = self.on_action.clone();
        let made = self.card.clone();
        let this = self.clone();
        let on_close: OnClose = Rc::new(move |_, cx| {
            if this.quits {
                cx.quit();
                true
            } else {
                this.hand_off(cx);
                false
            }
        });
        let card = move |_: &mut gpui::Window, cx: &mut gpui::App| {
            let card = cx.new(|cx| {
                let mut c = WelcomeView::new(tokens, frame, on_action, cx);
                c.stage = true;
                c
            });
            *made.borrow_mut() = card.clone();
            card
        };
        match native_window::open(stage, stage_ns, bounds, card, on_close, cx) {
            Ok(handle) => {
                native_window::show(handle.into(), cx);
                *self.native.borrow_mut() = Some(handle.into());
            }
            // The stage keeps drawing the window.
            Err(error) => eprintln!("The Welcome window could not open: {error:#}"),
        }
    }
    /// The card shows `frame`; a new step (another surface) arrives with
    /// the wave from the card before.
    pub fn set_frame(&self, frame: Frame, cx: &mut gpui::App) {
        let card = self.card.borrow().clone();
        if card.read(cx).frame.surface == frame.surface {
            card.update(cx, |c, cx| c.set_frame(frame, cx));
            return;
        }
        let tokens = card.read(cx).tokens.clone();
        let on_action = self.on_action.clone();
        let next = cx.new(|cx| {
            let mut c = WelcomeView::new(tokens, frame, on_action, cx);
            c.stage = true;
            c
        });
        *self.card.borrow_mut() = next.clone();
        // The `Stage` entity, not its window: once the Welcome has its own
        // window the stage window has gone.
        self.stage
            .update(cx, |stage, cx| stage.set_card(next.clone(), cx));
        let holder = self.native.borrow().unwrap_or_else(|| self.window.into());
        let _ = holder.update(cx, |_, window, cx| {
            next.update(cx, |c, cx| c.hold_focus(window, cx));
        });
    }
    /// The last step: the window eases out and the app's first window,
    /// opened a moment before, is there. Whatever is left of the stage (the
    /// intro replayed, a hand-off while its lights were still going down)
    /// fades with it; a stage already gone stays gone.
    pub fn hand_off(&self, cx: &mut gpui::App) {
        if self.handed_off.replace(true) {
            return;
        }
        let this = self.clone();
        cx.spawn(async move |cx| {
            // A few frames for the app's window to draw.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let deadline = cx.update(|cx| {
                if let Some(native) = this.native.borrow_mut().take() {
                    native_window::ease_out(native, cx);
                }
                // The `Stage` entity directly, not through the window: that
                // update fails while the stage window is mid-draw, and the
                // entity outlives a stage window already gone.
                this.stage.update(cx, |stage, cx| stage.hand_off(cx));
                this.stage.read(cx).sheet.dim_out.seconds + 0.45
            });
            // Safety net: a fullscreen Space switch or an occluded window
            // stops the stage drawing before its lights are out; never leave
            // the status-level veil on screen.
            cx.background_executor()
                .timer(std::time::Duration::from_secs_f64(deadline))
                .await;
            cx.update(|cx| this.remove_stage(cx));
        })
        .detach();
    }
    /// The stage's lights are out: its window goes, once, and the Welcome
    /// (if it is still up) becomes an ordinary window.
    fn remove_stage(&self, cx: &mut gpui::App) {
        if self.stage_gone.replace(true) {
            return;
        }
        remove_window_reliably(self.window.into(), cx);
        let native = *self.native.borrow();
        if let Some(native) = native {
            native_window::stage_left(native, cx);
        }
    }
}

/// Removes `handle`, retrying once via `cx.defer` if the window is currently
/// borrowed on GPUI's update stack.
fn remove_window_reliably(handle: AnyWindowHandle, cx: &mut gpui::App) {
    if handle.update(cx, |_, window, _| window.remove_window()).is_err() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// Opens the stage over the display with `frame` in its window; `intro`
/// plays the intro first (the first launch's Welcome).
pub fn open(
    frame: Frame,
    on_action: OnAction,
    intro: bool,
    quits: bool,
    on_sound: pm_shell::stage::OnSound,
    cx: &mut gpui::App,
) -> anyhow::Result<StageWindow> {
    // The stage is a screening room: its own dark scheme whatever the
    // system's, with the person's accessibility settings.
    let tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, pm_shell::tokens().accessibility);
    let card = Rc::new(RefCell::new(None::<Entity<WelcomeView>>));
    let made = card.clone();
    let action = on_action.clone();
    let window = pm_shell::stage::open_stage(
        move |_, cx| {
            let mut stage = Stage::new(tokens.clone(), CueSheet::default(), intro, cx);
            stage.on_sound(on_sound);
            let c = cx.new(|cx| {
                let mut c = WelcomeView::new(tokens, frame, action, cx);
                c.stage = true;
                c
            });
            stage.set_card(c.clone(), cx);
            *made.borrow_mut() = Some(c);
            stage
        },
        cx,
    )?;
    let card = card
        .borrow_mut()
        .take()
        .ok_or_else(|| anyhow::anyhow!("the stage opened without its card"))?;
    let stage = window.root(cx)?;
    let staged = StageWindow {
        window,
        stage: stage.clone(),
        card: Rc::new(RefCell::new(card)),
        on_action,
        native: Rc::default(),
        handed_off: Rc::new(Cell::new(false)),
        stage_gone: Rc::new(Cell::new(false)),
        quits,
    };
    let live = staged.clone();
    cx.subscribe(&stage, move |stage, event: &StageEvent, cx| match event {
        StageEvent::WindowLive => {
            // Defer out of `Stage::render` so `self.window` is no longer
            // borrowed on GPUI's update stack when `go_native` queries its bounds.
            let live = live.clone();
            cx.defer(move |cx| live.go_native(stage, cx));
        }
        StageEvent::Dark => {
            let live = live.clone();
            cx.defer(move |cx| live.remove_stage(cx));
        }
    })
    .detach();
    Ok(staged)
}

/// The intro again (Help › Replay Intro, `--replay-onboarding`):
/// the intro, then a window whose one action closes the stage. Nothing is
/// set up again.
pub fn replay(cx: &mut gpui::App) {
    let handle = Rc::new(RefCell::new(None::<StageWindow>));
    let close = handle.clone();
    let on_action: OnAction = Rc::new(move |id, cx| {
        if id == "done"
            && let Some(stage) = close.borrow().clone()
        {
            stage.hand_off(cx);
        }
    });
    let frame = Frame {
        surface: "S107-replay".into(),
        animate: true,
        preview: Some("welcome".into()),
        title: "Welcome to Powermove".into(),
        centred: true,
        buttons: vec![Button::new("done", "Done")],
        default: Some("done".into()),
        ..Frame::default()
    };
    match open(
        frame,
        on_action,
        true,
        false,
        Rc::new(crate::first_run::play_sound),
        cx,
    ) {
        Ok(stage) => *handle.borrow_mut() = Some(stage),
        Err(error) => eprintln!("The Welcome intro could not open: {error:#}"),
    }
}

/// Opens the native Interface Setup Wizard (Paper artboards 1-0 & HS-0) from
/// Settings › Mods & Extensions → `Customize…` or the Command Palette.
pub fn open_interface_setup(
    shell: Option<gpui::WeakEntity<pm_shell::view::Editor>>,
    controller: gpui::WeakEntity<crate::session::Controller>,
    cx: &mut gpui::App,
) {
    use gpui::{Bounds, Pixels, Size, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};
    use pm_shell::interface_setup_view::{InterfaceSetupView, ProviderOption, SetupAction};

    let tokens = pm_shell::tokens();
    let providers = vec![
        ProviderOption {
            group: "Powermove",
            id: "aero",
            label: "Aero",
            detail: "Built-in editor agent",
            mark: "powermove",
            connected: true,
        },
        ProviderOption {
            group: "Claude",
            id: "claude-opus",
            label: "Opus 5.5",
            detail: "Deep UI architecture & mods",
            mark: "provider.claude",
            connected: true,
        },
        ProviderOption {
            group: "Claude",
            id: "claude-sonnet",
            label: "Sonnet 5.5",
            detail: "Fast iterative customization",
            mark: "provider.claude",
            connected: true,
        },
        ProviderOption {
            group: "ChatGPT",
            id: "chatgpt",
            label: "GPT-5.4",
            detail: "Layout & extension authoring",
            mark: "provider.openai",
            connected: true,
        },
    ];

    let on_action: pm_shell::interface_setup_view::OnSetupAction = Rc::new(move |action, cx| {
        let Some(editor) = shell.as_ref().and_then(|w| w.upgrade()) else {
            return;
        };
        let ctrl = controller.upgrade();
        match action {
            SetupAction::UseDefault => {
                cx.defer(move |cx| {
                    let _ = editor.update(cx, |e, cx| e.reset_interface_mods(cx));
                    if let Some(c) = ctrl {
                        c.update(cx, |c, cx| c.sync_shell_after_control_plane(&editor, cx));
                    }
                });
            }
            SetupAction::Apply {
                bundle, workspace, ..
            } => {
                cx.defer(move |cx| {
                    let _ = editor.update(cx, |e, cx| {
                        e.apply_persisted_interface_mod(bundle, Some(&workspace), cx)
                    });
                    if let Some(c) = ctrl {
                        c.update(cx, |c, cx| c.sync_shell_after_control_plane(&editor, cx));
                    }
                });
            }
        }
    });

    let win_size: Size<Pixels> = size(
        px(tokens.metrics.welcome_width),
        px(tokens.metrics.welcome_height),
    );
    let bounds = Bounds::centered(None, win_size, cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(14.))),
        }),
        focus: true,
        show: true,
        is_resizable: false,
        window_min_size: Some(win_size),
        ..Default::default()
    };
    let _ = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| InterfaceSetupView::new(tokens, vec![], providers, on_action, cx));
        view.update(cx, |_, cx| {
            cx.observe_window_appearance(window, |v, _, cx| {
                let fresh = pm_shell::tokens();
                v.tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, fresh.accessibility);
                cx.notify();
            })
            .detach();
        });
        view
    });
}
