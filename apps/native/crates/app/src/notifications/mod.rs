//! S114 agent notifications and their authorization outcome (N007), over
//! pm-services `surface_backing::authorization`. The agent panel's run loop
//! tells us a run was sent, finished or asked a question; the policy decides,
//! the system's [`Center`] presents. Authorization is asked the first time
//! a run is sent, never at launch, and a denial changes nothing in the app.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
use crate::session::Controller;
use gpui::*;
#[cfg(target_os = "linux")]
use linux::{Center, frontmost};
#[cfg(target_os = "macos")]
use mac::{Center, frontmost};
use pm_panel_agentpanel::runtime::Notice;
use pm_services::{
    Result as ServiceResult,
    surface_backing::authorization::{
        Authorization, AuthorizationHost, AuthorizationRequest, Capability, CompletionNotice,
        Delivery, NotificationContext, NotificationHost, Notifications,
    },
};
use std::{
    collections::HashMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

/// The bundled sound, played by the notification itself so Focus applies.
const SOUND: &str = "little-victory-deep.wav";

/// A notification someone chose.
struct Click {
    id: String,
    /// The desktop's word that the person asked for our window (Wayland).
    token: Option<String>,
}

static NOTICES: OnceLock<async_channel::Sender<(u64, Notice)>> = OnceLock::new();
/// Last known authorization, written from the center's callbacks.
static STATUS: AtomicU8 = AtomicU8::new(0);
static CLICKS: OnceLock<async_channel::Sender<Click>> = OnceLock::new();

fn record(status: Authorization) {
    let code = match status {
        Authorization::NotDetermined => 0,
        Authorization::Authorized => 1,
        Authorization::Provisional => 2,
        Authorization::Denied => 3,
        _ => 4,
    };
    STATUS.store(code, Ordering::Release);
    pm_builtins::set_notification_status(status);
}
fn chosen(click: Click) {
    if let Some(tx) = CLICKS.get() {
        let _ = tx.try_send(click);
    }
}
pub fn status() -> Authorization {
    match STATUS.load(Ordering::Acquire) {
        0 => Authorization::NotDetermined,
        1 => Authorization::Authorized,
        2 => Authorization::Provisional,
        3 => Authorization::Denied,
        _ => Authorization::Unavailable,
    }
}

/// The sink one window's agent runtime reports to.
pub fn sink(window_key: u64) -> Arc<pm_builtins::NoticeSink> {
    Arc::new(move |notice| {
        if let Some(tx) = NOTICES.get() {
            let _ = tx.try_send((window_key, notice));
        }
    })
}

struct State {
    policy: Notifications,
    center: Option<Center>,
    /// Delivered notices by identifier (thread), for a click.
    delivered: HashMap<String, CompletionNotice>,
}
impl Global for State {}

/// Once per app: listens for notices and notification clicks.
pub fn install(cx: &mut App) {
    if NOTICES.get().is_some() {
        return;
    }
    let (tx, rx) = async_channel::unbounded();
    let _ = NOTICES.set(tx);
    let (clicks_tx, clicks) = async_channel::unbounded();
    let _ = CLICKS.set(clicks_tx);
    cx.set_global(State {
        policy: Notifications::default(),
        center: Center::new(),
        delivered: HashMap::new(),
    });
    if let Some(center) = &cx.global::<State>().center {
        center.refresh();
    }
    cx.spawn(async move |cx| {
        while let Ok((window, notice)) = rx.recv().await {
            cx.update(|cx| handle(window, notice, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(click) = clicks.recv().await {
            cx.update(|cx| clicked(click, cx));
        }
    })
    .detach();
}

fn handle(window: u64, notice: Notice, cx: &mut App) {
    let state = cx.global_mut::<State>();
    let Some(center) = state.center.as_ref() else {
        return;
    };
    center.refresh();
    let mut host = Host(center);
    let (notice, stopped) = match notice {
        Notice::Sent { .. } => {
            let _ = state.policy.run_sent(&mut host);
            return;
        }
        Notice::Finished {
            thread,
            run,
            stopped,
        } => (
            CompletionNotice::finished(run.clone(), run, thread, window.to_string()),
            stopped,
        ),
        Notice::Question {
            thread,
            run,
            item,
            text,
        } => (
            CompletionNotice::question(item, run, thread, window.to_string(), &text),
            false,
        ),
    };
    let context = NotificationContext {
        enabled: true,
        frontmost: frontmost(cx),
        agent_visible: agent_visible(window, cx),
        stopped_by_user: stopped,
    };
    let state = cx.global_mut::<State>();
    let Some(center) = state.center.as_ref() else {
        return;
    };
    if let Ok(Delivery::Sent) = state.policy.complete(&mut Host(center), &notice, context) {
        state
            .delivered
            .insert(notice.identifier().to_owned(), notice);
    }
}

fn controller(window: u64, cx: &App) -> Option<Entity<Controller>> {
    crate::entry::editor(window, cx)
}
fn agent_visible(window: u64, cx: &App) -> bool {
    controller(window, cx).is_some_and(|c| c.read(cx).builtins.windows.contains_key("agent"))
}

/// A click brings the thread's window forward with that conversation open.
fn clicked(click: Click, cx: &mut App) {
    let state = cx.global::<State>();
    let Some(notice) = state.delivered.get(&click.id).cloned() else {
        // An export's, or what someone else did: the Mac has already brought
        // the app forward.
        #[cfg(target_os = "linux")]
        if let Some(window) = crate::entry::last_editor(cx) {
            let _ = window.update(cx, |_, window, _| raise(window, click.token.as_deref()));
        }
        return;
    };
    let Some(center) = state.center.as_ref() else {
        return;
    };
    let _ = state.policy.activate(&mut Host(center), &notice);
    let Some(window) = notice.window_id.parse::<u64>().ok() else {
        return;
    };
    let Some(editor) = controller(window, cx) else {
        return;
    };
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find(|w| w.window_id().as_u64() == window)
    {
        let _ = handle.update(cx, |_, w, cx| {
            raise(w, click.token.as_deref());
            editor.update(cx, |v, cx| v.switch_agent_task(notice.thread_id, w, cx));
        });
    }
}
fn raise(window: &Window, token: Option<&str>) {
    if !token.is_some_and(|token| window.activate_with_token(token)) {
        window.activate();
    }
}

struct Host<'a>(&'a Center);
impl AuthorizationHost for Host<'_> {
    fn status(&mut self, capability: Capability, _: &str) -> ServiceResult<Authorization> {
        Ok(match capability {
            Capability::Notifications => status(),
            _ => Authorization::Unavailable,
        })
    }
    fn request(&mut self, request: &AuthorizationRequest) -> ServiceResult<Authorization> {
        if request.capability == Capability::Notifications {
            self.0.request();
        }
        Ok(status())
    }
}
impl NotificationHost for Host<'_> {
    fn deliver(&mut self, notice: &CompletionNotice) -> ServiceResult<()> {
        self.0.deliver(notice);
        Ok(())
    }
    /// The click itself is handled in `clicked`, which has the App.
    fn activate_thread(&mut self, _: &str, _: &str) -> ServiceResult<()> {
        Ok(())
    }
}

/// Export notices share the native center and only appear in the background.
pub fn export_finished(success: bool, body: &str, cx: &mut App) {
    export_said(if success { "Export complete" } else { "Export failed" }, body, cx);
}
pub(crate) fn export_said(title: &str, body: &str, cx: &mut App) {
    if !frontmost(cx) {
        say("export", title, body, cx);
    }
}
/// The watcher can watch it: a notice of its own for each video.
pub(crate) fn review_ready(video: &str, title: &str, cx: &mut App) {
    if !frontmost(cx) {
        say(video, title, "Their link plays it now.", cx);
    }
}
/// From here on others may wait for this person: asks to send notifications,
/// unless that was answered before.
pub fn others_wait(cx: &mut App) {
    if !cx.has_global::<State>() {
        return;
    }
    let state = cx.global_mut::<State>();
    if let Some(center) = state.center.as_ref() {
        center.refresh();
        let _ = state.policy.run_sent(&mut Host(center));
    }
}
/// Says what someone else did. In front too, unless Home is up, which has it.
pub fn from_others(id: &str, title: &str, body: &str, cx: &mut App) {
    if !frontmost(cx) || !crate::entry::editors(cx).iter().any(|editor| editor.read(cx).home_visible) {
        say(id, title, body, cx);
    }
}
/// Another of the same `id` takes the place of the one before.
fn say(id: &str, title: &str, body: &str, cx: &mut App) {
    let Some(center) = cx.try_global::<State>().and_then(|state| state.center.as_ref()) else { return; };
    let mut notice = CompletionNotice::finished(id.into(), id.into(), id.into(), String::new());
    notice.title = title.into();
    notice.body = body.into();
    center.deliver(&notice);
}
