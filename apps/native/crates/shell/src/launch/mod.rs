//! The application host: what starts the app, opens its editor windows and
//! brings them back after a relaunch. `mac` and `linux` hold the platform and
//! the device each system draws with.
use crate::{integration, native, session, theme, view};
use gpui::{prelude::*, *};
use pm_design::{Scheme, Tokens};
use std::rc::Rc;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(target_os = "macos")]
use mac::{button_down, install_host, system_scheme, window_options};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "linux")]
use linux::{button_down, install_host, system_scheme, window_options};

/// Opens the editor windows. Whoever holds the gate calls it exactly once.
pub type Finish = Rc<dyn Fn(&mut App)>;
pub type Gate = Box<dyn FnOnce(Finish, &mut App)>;
/// Files and `powermove://` links LaunchServices hands the app (Finder, the
/// Dock icon, `open`), as absolute URL strings, in arrival order.
pub type OpenUrls = Rc<dyn Fn(Vec<String>, &mut App)>;

/// A cold start delivers its documents before `run`'s callback: listen
/// first, hand them over once the app exists.
fn listen_for_urls(app: &Application) -> async_channel::Receiver<Vec<String>> {
    let (urls_tx, urls_rx) = async_channel::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| {
        let _ = urls_tx.try_send(urls);
    });
    urls_rx
}
fn open_pending_urls(urls_rx: async_channel::Receiver<Vec<String>>, open_urls: Option<OpenUrls>, cx: &mut App) {
    if let Some(open_urls) = open_urls {
        cx.spawn(async move |cx| {
            while let Ok(urls) = urls_rx.recv().await {
                cx.update(|cx| open_urls(urls, cx));
            }
        })
        .detach();
    }
}

/// Development builds: a review's `press:` holds the button until its
/// `release:` (the real button is up while a background review drags).
static REVIEW_HELD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Held by input the app dispatches itself (`computer_use_panel`: an
/// agent's or a tester's drag) from its press to its release, while the real
/// button is up.
static SYNTHETIC_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_synthetic_button_held(held: bool) {
    SYNTHETIC_HELD.store(held, std::sync::atomic::Ordering::Relaxed);
}
/// Whether the left mouse button is down now, by a hand or by input the app
/// dispatches itself.
pub fn left_button_held() -> bool {
    if cfg!(debug_assertions) && REVIEW_HELD.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    if SYNTHETIC_HELD.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    button_down()
}
pub fn tokens() -> Tokens {
    let scheme = match std::env::var("PM_NATIVE_APPEARANCE").as_deref() {
        Ok("light") => Scheme::Light,
        Ok("dark") => Scheme::Dark,
        _ => system_scheme(),
    };
    theme::tokens(scheme, native::settings())
}
/// Reopens the saved windows and tabs, every one (as v1 did), with the one
/// that was in front in front again. With no session, one new window.
fn restore_session(cx: &mut App) {
    let mut front = None;
    let path = view::session_path().filter(|p| p.exists());
    let plan = path
        .as_ref()
        .and_then(|p| match session::Session::load(p) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("Window session could not be restored: {e}");
                None
            }
        })
        .map(|s| {
            let plan = s.launch_plan(crate::tabs_mode(), keeps_windows());
            front = s.key
                .filter(|k| plan.iter().any(|w| w.id == *k))
                .or_else(|| plan.first().map(|w| w.id));
            plan
        })
        .unwrap_or_default();
    // The file holds what this launch reopens and nothing older: entries an
    // earlier build left behind go (PM-392). Queued before any window
    // writes its own state.
    if let Some(path) = &path
        && !plan.is_empty()
    {
        session::write(
            path,
            session::Change::Replace(session::Session {
                version: 1,
                windows: plan.clone(),
                key: front,
                complete: true,
            }),
        );
    }
    if plan.is_empty() {
        open_editor_window(cx, true, None, None);
        return;
    }
    // The front window's project opens first; the others' after its first
    // frame (`native::front_restoring`).
    if plan.len() > 1 {
        native::set_front_restoring(front);
        native::set_restore_arranging(true);
    }
    // The window (or tab group) that was in front opens last, so it lies
    // over the others from the start.
    for state in session::front_first(plan, front) {
        let id = state.id;
        let leader = state.tab_group;
        open_editor_window(cx, true, Some(state), None);
        if let Some(leader) = leader {
            native::join_restored_tab(leader, id);
        }
    }
    // Pick the saved tab as part of opening the initial windows, before
    // returning to the run loop where a person can pick a different one.
    if let Some(id) = front {
        native::bring_session_window(id);
    }
    native::set_restore_arranging(false);
}
/// Every window and tab comes back on relaunch with its project, as v1
/// restored its open tabs (owner, 2026-11-15), whatever the system's “Close
/// windows when quitting an application”. `PM_NATIVE_RESTORE=one` brings
/// back the front window alone (tests, reviews).
fn keeps_windows() -> bool {
    std::env::var("PM_NATIVE_RESTORE").as_deref() != Ok("one")
}
/// A new editor window, cascaded from the key one (File ▸ New Window).
pub fn open_editor(cx: &mut App) {
    open_editor_window(cx, true, None, None);
}
/// A new editor window as a native tab of `leader`'s (Tabs mode), else a
/// window of its own.
pub fn open_editor_tab(cx: &mut App, leader: u64) {
    let leader = (crate::tabs_mode() && leader != 0).then_some(leader);
    open_editor_window(cx, true, None, leader);
}
fn next_window_id() -> u64 {
    thread_local! { static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
    let saved = view::session_path()
        .filter(|p| p.exists())
        .and_then(|p| session::Session::load(&p).ok())
        .map_or(1, |s| s.next_id());
    NEXT.with(|n| {
        let id = n.get().max(saved);
        n.set(id + 1);
        id
    })
}
fn open_editor_window(
    cx: &mut App,
    visible: bool,
    restore: Option<session::WindowState>,
    tab_leader: Option<u64>,
) {
    // The key editor window, for cascading a brand-new window. Read from AppKit:
    // this can run inside that editor's own update.
    let cascade = native::editor_frame();
    let t = tokens();
    let t = theme::editor_tokens(t.scheme, t.accessibility);
    let m = t.metrics;
    let focus = visible && restore.is_none();
    // A tab shows in its leader's window, never for a moment in its own.
    let joins = cfg!(not(target_os = "macos"))
        && (tab_leader.is_some() || restore.as_ref().is_some_and(|s| s.tab_group.is_some()));
    let result = cx.open_window(
        window_options()
            .show(visible && !joins)
            .focus(focus)
            .titlebar(Some(TitlebarOptions {
                title: Some("Untitled".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }))
            .window_bounds(Some(WindowBounds::Windowed(Bounds::new(
                point(px(m.toolbar), px(m.toolbar)),
                size(px(m.window_width), px(m.window_height)),
            )))),
        move |window, cx| {
            window.set_window_title("Untitled");
            let (host, rx) = install_host(window, t.clone(), cx);
            #[cfg(all(target_os = "macos", debug_assertions))]
            if !visible {
                host.borrow().smoke_validate();
                host.borrow_mut().smoke_title_chrome();
            }
            let window_id = if visible {
                restore.as_ref().map_or_else(next_window_id, |s| s.id)
            } else {
                0
            };
            if let Some(s) = restore.as_ref().filter(|_| visible) {
                host.borrow_mut().restored_project = Some((s.project.clone(), keeps_windows()));
                host.borrow_mut().restored_front = native::front_restoring() == Some(s.id);
                host.borrow_mut().restored_pages = s.pages.clone();
                host.borrow_mut().restored_name = s.name.clone();
                // Its tab says which project it is from the first frame.
                if let Some(name) = &s.name {
                    window.set_window_title(name);
                }
            }
            if visible {
                let h = host.borrow();
                h.set_window_id(window_id);
                match &restore {
                    Some(s) => h.apply_frame(s.frame, s.fullscreen, s.maximized),
                    None if tab_leader.is_none() => {
                        if let Some(from) = cascade {
                            h.cascade_from(from);
                        }
                    }
                    None => {}
                }
                if let Some(s) = &restore {
                    native::restore_tab_index(&h.window, s.tab_index);
                }
                if let Some(leader) = tab_leader {
                    h.join_tabs(leader);
                }
            }
            // A restored frame lands before GPUI hears of resizes: take the
            // content size now, or the first frames lay out at the default
            // size (Home showed a band of empty window at launch).
            window.bounds_changed(cx);
            let integration = cx
                .try_global::<integration::AppIntegration>()
                .map(|g| g.0.clone())
                .map(|factory| factory(host.clone(), window, cx));
            let integrated = integration.is_some();
            let editor = cx.new(|cx| {
                let mut editor = view::Editor::new(t, Some(host), cx);
                if let Some(i) = &integration {
                    i.observe(cx);
                }
                editor.integration = integration;
                if let Some(state) = &restore {
                    editor.restore(state);
                } else {
                    editor.window_id = window_id;
                }
                editor
            });
            editor.update(cx, |v, cx| {
                cx.observe_window_appearance(window, |v, w, cx| v.follow_appearance(w, cx))
                    .detach();
                #[cfg(not(target_os = "macos"))]
                cx.observe_global_in::<theme::ProfileScheme>(window, view::Editor::follow_appearance)
                    .detach();
                cx.observe_window_bounds(window, |v, _, cx| v.schedule_session(cx))
                    .detach();
                cx.observe_window_activation(window, |v, w, cx| {
                    v.schedule_session(cx);
                    // The original app cancels a drag when the window loses
                    // focus (⌘-Tab mid-drag); a missed release still drops.
                    if !w.is_window_active() {
                        v.cancel_gesture(cx);
                    }
                })
                .detach();
                v.persist_session();
            });
            // Integrated apps own document close/save decisions. GPUI keeps
            // only one should-close callback: replacing theirs here bypasses
            // durability and can leave kernel sessions without a window.
            if !integrated {
                let closing = editor.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    let _ = closing.update(cx, |v, _| v.forget_session());
                    true
                });
            }
            let weak = editor.downgrade();
            let handle = window.window_handle();
            cx.spawn(async move |cx| {
                while let Ok(cmd) = rx.recv().await {
                    let r = handle.update(cx, |_, window, cx| {
                        weak.update(cx, |v, cx| v.command(cmd, window, cx))
                    });
                    if r.is_err() {
                        break;
                    }
                }
            })
            .detach();
            if visible {
                review_open(editor.downgrade(), window.window_handle(), cx);
            }
            editor
        },
    );
    if let Err(e) = result {
        eprintln!("Could not open editor: {e}");
    }
}
/// Development builds only: `--open a,b` (`PM_NATIVE_REVIEW_OPEN`) runs those
/// commands in the first editor window once it has settled, so design review
/// captures reach Settings, sheets and the palette without the menu bar or focus.
#[cfg(debug_assertions)]
pub(crate) fn review_splitter(
    action: &str,
    x: f32,
    y: f32,
    offset: f32,
    window: &mut Window,
    cx: &mut App,
) {
    thread_local! { static ORIGIN: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) }; }
    ORIGIN.with(|origin| {
        if action == "press" {
            origin.set(Some((x, y)));
        }
        if let Some((x, y)) = origin.get() {
            review_pointer(&format!("{action}:{x}:{}", y + offset), window, cx);
        }
        if action == "release" {
            origin.set(None);
        }
    });
}
/// Development builds: `pointer:x:y`, `click:x:y`, `dblclick:x:y` and
/// `drag:x:y:x:y` (window points) as GPUI input, so a review can hover,
/// click and drag without the real pointer; `press:x:y`, `move:x:y` and
/// `release:x:y` split a drag so a capture can see it under way. False for
/// any other name.
pub(crate) fn review_pointer(name: &str, window: &mut Window, cx: &mut App) -> bool {
    let mut parts = name.split(':');
    let kind = parts.next().unwrap_or_default();
    if !matches!(
        kind,
        "pointer" | "click" | "dblclick" | "drag" | "press" | "move" | "release"
    ) {
        return false;
    }
    let at: Vec<f32> = parts.filter_map(|v| v.parse().ok()).collect();
    if at.len() != if kind == "drag" { 4 } else { 2 } {
        return false;
    }
    let position = gpui::point(gpui::px(at[0]), gpui::px(at[1]));
    let modifiers = gpui::Modifiers::default();
    let moved = |position, held: bool| {
        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: held.then_some(gpui::MouseButton::Left),
            modifiers,
        })
    };
    let down = |position, click_count| {
        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        })
    };
    let up = |position, click_count| {
        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position,
            modifiers,
            click_count,
        })
    };
    match kind {
        "press" => {
            REVIEW_HELD.store(true, std::sync::atomic::Ordering::Relaxed);
            window.dispatch_event(moved(position, false), cx);
            window.dispatch_event(down(position, 1), cx);
            return true;
        }
        "move" => {
            window.dispatch_event(moved(position, true), cx);
            return true;
        }
        "release" => {
            REVIEW_HELD.store(false, std::sync::atomic::Ordering::Relaxed);
            window.dispatch_event(moved(position, true), cx);
            window.dispatch_event(up(position, 1), cx);
            return true;
        }
        _ => {}
    }
    window.dispatch_event(moved(position, false), cx);
    match kind {
        "drag" => {
            let to = gpui::point(gpui::px(at[2]), gpui::px(at[3]));
            window.dispatch_event(down(position, 1), cx);
            for step in 1..=8 {
                let along = position + (to - position) * (step as f32 / 8.);
                window.dispatch_event(moved(along, true), cx);
            }
            window.dispatch_event(up(to, 1), cx);
        }
        "click" | "dblclick" => {
            for click_count in 1..=if kind == "click" { 1 } else { 2 } {
                window.dispatch_event(down(position, click_count), cx);
                window.dispatch_event(up(position, click_count), cx);
            }
        }
        _ => {}
    }
    true
}
fn review_open(editor: WeakEntity<view::Editor>, handle: AnyWindowHandle, cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Some(names) = std::env::var("PM_NATIVE_REVIEW_OPEN")
        .ok()
        .filter(|_| cfg!(debug_assertions))
    else {
        return;
    };
    ONCE.call_once(|| {
        cx.spawn(async move |cx| {
            // Wait for the project and built-ins to load, then space the commands out.
            let mut wait = 8;
            for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(wait))
                    .await;
                wait = 3;
                // Synthetic pointer input goes into the window as GPUI
                // events (`review_pointer`).
                if handle
                    .update(cx, |_, window, cx| review_pointer(name, window, cx))
                    .unwrap_or(false)
                {
                    wait = 1;
                    continue;
                }
                let cmd = native::Command {
                    name: name.into(),
                    args: Vec::new(),
                    token: None,
                };
                let _ = handle.update(cx, |_, window, cx| {
                    editor.update(cx, |v, cx| v.command(cmd, window, cx))
                });
                if name.starts_with("reviewSplitter:") {
                    wait = 1;
                }
            }
        })
        .detach();
    });
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn startup_restore_does_not_reselect_a_window_after_a_timer() {
    let restore = include_str!("mod.rs")
        .split_once("fn restore_session(")
        .unwrap()
        .1
        .split_once("fn keeps_windows(")
        .unwrap()
        .0;
    assert!(!restore.contains(".timer("), "startup must not steal a later selection");
}
