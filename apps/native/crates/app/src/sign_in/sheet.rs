//! The sign-in sheet: its window, its workers and its buttons.
use super::*;
use gpui::{AnyWindowHandle, App, AppContext as _, Bounds, Entity, WindowBounds, WindowKind};
use pm_shell::welcome_view::{OnAction, WelcomeView, sheet_size};
use std::{cell::RefCell, rc::Rc};

/// The open sign-in sheet: its flow, its view and window.
struct Sheet {
    flow: SignInFlow,
    view: Option<Entity<WelcomeView>>,
    window: Option<AnyWindowHandle>,
}
thread_local! {
    static OPEN: RefCell<Option<Rc<RefCell<Sheet>>>> = const { RefCell::new(None) };
}

/// The sign-in sheet on `parent`: the email first. One sheet at a time.
pub fn open(parent: pm_shell::OsWindow, cx: &mut App) {
    if OPEN.with(|open| open.borrow().is_some()) {
        return;
    }
    // The GPUI window `parent` is, for the sheet to hang from.
    let Some(owner) = cx.windows().into_iter().find(|handle| {
        handle
            .update(cx, |_, window, _| {
                pm_shell::os_window(window).is_some_and(|w| std::ptr::eq(&*w, &*parent))
            })
            .unwrap_or(false)
    }) else {
        return;
    };
    let sheet = Rc::new(RefCell::new(Sheet {
        flow: SignInFlow::default(),
        view: None,
        window: None,
    }));
    OPEN.with(|open| *open.borrow_mut() = Some(sheet.clone()));
    let on_action: OnAction = {
        let sheet = sheet.clone();
        Rc::new(move |id, cx| act(&sheet, id, cx))
    };
    let frame = sheet_frame(&sheet.borrow().flow);
    let tokens = pm_shell::tokens();
    let (w, h) = sheet_size();
    let mut options = gpui::WindowOptions::new().kind(WindowKind::Dialog);
    options.parent = Some(owner);
    options.is_resizable = false;
    options.is_minimizable = false;
    options.is_movable = false;
    let made = sheet.clone();
    let opened = cx.open_window(
        options.window_bounds(Some(WindowBounds::Windowed(Bounds::new(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(w), gpui::px(h)),
        )))),
        move |window, cx| {
            let view = cx.new(|cx| {
                let mut view = WelcomeView::new(tokens, frame, on_action, cx);
                view.sheet = true;
                view.hold_focus(window, cx);
                view
            });
            made.borrow_mut().view = Some(view.clone());
            view
        },
    );
    match opened {
        Ok(handle) => sheet.borrow_mut().window = Some(handle.into()),
        Err(error) => {
            eprintln!("The sign-in sheet could not open: {error:#}");
            OPEN.with(|open| *open.borrow_mut() = None);
        }
    }
}

/// Shows the flow as it stands.
fn refresh(sheet: &Rc<RefCell<Sheet>>, cx: &mut App) {
    let (view, frame) = {
        let s = sheet.borrow();
        (s.view.clone(), sheet_frame(&s.flow))
    };
    if let Some(view) = view {
        view.update(cx, |v, cx| v.set_frame(frame, cx));
    }
}

/// Closes the sheet; a Google sign-in still out is let go.
fn close(sheet: &Rc<RefCell<Sheet>>, cx: &mut App) {
    crate::cloud::cancel_google(cx);
    crate::cloud::cancel_human(cx);
    let window = sheet.borrow_mut().window.take();
    OPEN.with(|open| *open.borrow_mut() = None);
    if let Some(window) = window {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
}

/// One of the sheet's actions, or its fields' typing and keys.
fn act(sheet: &Rc<RefCell<Sheet>>, id: &str, cx: &mut App) {
    let stage = sheet.borrow().flow.stage;
    if id == "cancel_verify" || (id == "escape" && sheet.borrow().flow.verifying) {
        // The worker stops waiting; the request fails and the step says so.
        return crate::cloud::cancel_human(cx);
    }
    match (stage, id) {
        (SignInStage::Email, "cancel" | "escape") | (_, "cancel") => return close(sheet, cx),
        (SignInStage::Done, "done" | "signed_in" | "escape") => return close(sheet, cx),
        (SignInStage::Handle, "not_now" | "escape") => {
            let mut s = sheet.borrow_mut();
            s.flow.stage = SignInStage::Done;
            s.flow.error = None;
            drop(s);
            refresh(sheet, cx);
            return after(sheet, SIGNED_IN_PAUSE * 3, "signed_in", cx);
        }
        (SignInStage::Handle, "choose" | "continue") => return claim(sheet, cx),
        (SignInStage::Email, "google") => return google(sheet, cx),
        (SignInStage::Browser, "back" | "escape") => {
            crate::cloud::cancel_google(cx);
            sheet.borrow_mut().flow.stage = SignInStage::Email;
            return refresh(sheet, cx);
        }
        _ => {}
    }
    let effects = sheet.borrow_mut().flow.act(id);
    if let Some(effects) = effects {
        apply(sheet, effects, cx);
    }
    refresh(sheet, cx);
}

/// While a code is on its way or being checked, the sheet follows the
/// registry's browser check: "Verify in your browser…" while the worker
/// waits on it, the step again once it is done.
fn watch_human(sheet: &Rc<RefCell<Sheet>>, cx: &mut App) {
    let sheet = sheet.clone();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            let done = cx.update(|cx| {
                let verifying = crate::cloud::verifying_human(cx);
                let (changed, waiting) = {
                    let mut s = sheet.borrow_mut();
                    let changed = s.flow.verifying != verifying;
                    s.flow.verifying = verifying;
                    (changed, s.flow.busy || s.flow.resending)
                };
                if changed {
                    refresh(&sheet, cx);
                }
                !waiting && !verifying
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

fn apply(sheet: &Rc<RefCell<Sheet>>, effects: Vec<Effect>, cx: &mut App) {
    for effect in effects {
        match effect {
            Effect::SendCode(email) => {
                watch_human(sheet, cx);
                let sheet = sheet.clone();
                crate::cloud::send_code(email, cx, move |result, cx| {
                    let effects = sheet.borrow_mut().flow.code_sent(result);
                    apply(&sheet, effects, cx);
                    refresh(&sheet, cx);
                });
            }
            Effect::VerifyCode { email, code } => {
                watch_human(sheet, cx);
                let sheet = sheet.clone();
                crate::cloud::verify_code(email, code, cx, move |result, cx| {
                    let effects = sheet.borrow_mut().flow.verified(result);
                    arrived(&sheet, effects, cx);
                });
            }
            Effect::After(wait, id) => after(sheet, wait, id, cx),
        }
    }
}

/// Signed in (or not): a new account chooses its handle first; else
/// "You’re in", and the sheet closes after a moment.
fn arrived(sheet: &Rc<RefCell<Sheet>>, effects: Vec<Effect>, cx: &mut App) {
    let done = sheet.borrow().flow.stage == SignInStage::Done;
    if done && crate::cloud::needs_handle(cx) {
        let mut s = sheet.borrow_mut();
        s.flow.stage = SignInStage::Handle;
        s.flow.revision += 1;
        drop(s);
        return refresh(sheet, cx);
    }
    refresh(sheet, cx);
    if done {
        // The check, then the sheet goes.
        after(sheet, SIGNED_IN_PAUSE * 3, "signed_in", cx);
    } else {
        apply(sheet, effects, cx);
    }
}

fn after(sheet: &Rc<RefCell<Sheet>>, wait: Duration, id: &'static str, cx: &mut App) {
    let sheet = sheet.clone();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        let _ = cx.update(|cx| {
            // Only the sheet still open hears it.
            if OPEN.with(|open| {
                open.borrow()
                    .as_ref()
                    .is_some_and(|o| Rc::ptr_eq(o, &sheet))
            }) {
                act(&sheet, id, cx);
            }
        });
    })
    .detach();
}

/// Choose Handle: the registry claims it for the account.
fn claim(sheet: &Rc<RefCell<Sheet>>, cx: &mut App) {
    let handle = {
        let mut s = sheet.borrow_mut();
        if s.flow.busy {
            return;
        }
        let handle = s.flow.handle.clone();
        if let Some(message) = crate::cloud::invalid_handle(&handle) {
            s.flow.error = Some((message, None));
            s.flow.shake += 1;
            drop(s);
            return refresh(sheet, cx);
        }
        s.flow.busy = true;
        s.flow.error = None;
        handle
    };
    refresh(sheet, cx);
    let done = sheet.clone();
    crate::cloud::claim_handle(handle.clone(), cx, move |result, cx| {
        let mut s = done.borrow_mut();
        s.flow.busy = false;
        match result {
            Ok(()) => {
                s.flow.stage = SignInStage::Done;
                drop(s);
                refresh(&done, cx);
                after(&done, SIGNED_IN_PAUSE * 3, "signed_in", cx);
            }
            Err(code) => {
                s.flow.error = Some((crate::cloud::handle_error(&code, &handle), None));
                s.flow.shake += 1;
                drop(s);
                refresh(&done, cx);
            }
        }
    });
}

/// Continue with Google: the browser, then the return link.
fn google(sheet: &Rc<RefCell<Sheet>>, cx: &mut App) {
    let done = sheet.clone();
    let started = crate::cloud::sign_in_with_google(cx, move |result, cx| {
        let mut s = done.borrow_mut();
        match result {
            Ok(email) => {
                s.flow.stage = SignInStage::Code;
                s.flow.busy = true;
                drop(s);
                // As a checked code arrives: the handle, or "You’re in".
                let effects = done.borrow_mut().flow.verified(Ok(email));
                arrived(&done, effects, cx);
            }
            Err(message) => {
                s.flow.stage = SignInStage::Email;
                s.flow.error = Some((message, None));
                drop(s);
                refresh(&done, cx);
            }
        }
    });
    let mut s = sheet.borrow_mut();
    match started {
        Ok(()) => {
            s.flow.stage = SignInStage::Browser;
            s.flow.error = None;
        }
        Err(message) => s.flow.error = Some((message, None)),
    }
    drop(s);
    refresh(sheet, cx);
}
