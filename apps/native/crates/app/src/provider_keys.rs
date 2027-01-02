//! Settings › Providers, the app's part: the Keychain and the system HTTP
//! stack for `pm-agents` (the Anthropic key, Powermove's model requests;
//! never Codex's or Claude Code's own sign-in items), and the native sheet that takes an OpenAI
//! or Anthropic API key in a secure field. The key goes from the field to
//! the Keychain (Anthropic) or to Codex, which saves it in the shared item
//! (OpenAI); it is never published, logged or written to the profile.
use pm_environment::here;
use crate::sheets::{OpenSheet, from_surface};
use gpui::{App, AsyncApp, Global};
use pm_agents::edge::{Chunk, Net, NetRequest, Secrets};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Generic passwords in the login Keychain, or on Linux the desktop's
/// keyring, by exact service and account.
#[derive(Debug)]
pub struct Keychain;
impl Secrets for Keychain {
    fn read(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        crate::cloud::keychain::read(service, account)
    }
    fn write(&self, service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
        crate::cloud::keychain::write(service, account, bytes)
    }
    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        crate::cloud::keychain::delete(service, account)
    }
}

/// The system HTTP stack, each request held to its own origin (a redirect
/// elsewhere is never followed with its headers).
#[derive(Debug)]
pub struct SystemNet;
impl Net for SystemNet {
    fn stream(
        &self,
        request: &NetRequest<'_>,
        stop: &AtomicBool,
        on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        use pm_compat_runner::net::{self, Reach, Streamed};
        use std::sync::mpsc;
        let origin = url::Url::parse(request.url)
            .map(|u| u.origin().ascii_serialization())
            .map_err(|e| e.to_string())?;
        let (tx, chunks) = mpsc::channel();
        let mut pending = net::stream(
            pm_runtime_v8::FetchRequest {
                url: request.url.into(),
                method: request.method.into(),
                headers: request.headers.to_vec(),
                body: request.body.to_vec(),
                // An agent's program (`runtime::install_with`) is the largest.
                max_response_bytes: 512 << 20,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(3600),
            },
            Reach::Origin(crate::providers::origin_static(origin)),
            tx,
        )
        .map_err(|e| plain(&e))?;
        let mut deliver = |chunk: Streamed| match chunk {
            Streamed::Status(code) => on(Chunk::Status(code)),
            Streamed::Data(bytes) => on(Chunk::Data(&bytes)),
        };
        loop {
            if stop.load(Ordering::Acquire) {
                pending.cancel();
                return Err("Stopped.".into());
            }
            match chunks.recv_timeout(std::time::Duration::from_millis(20)) {
                Ok(chunk) => {
                    if let Err(error) = deliver(chunk) {
                        pending.cancel();
                        return Err(error);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(done) = pending.poll() {
                        while let Ok(chunk) = chunks.try_recv() {
                            deliver(chunk)?;
                        }
                        return done.map(|_| ()).map_err(|e| plain(&e));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return pending
                        .poll()
                        .unwrap_or_else(|| Err(pm_runtime_v8::Error::Host("ended".into())))
                        .map(|_| ())
                        .map_err(|e| plain(&e));
                }
            }
        }
    }
}

/// Why a request ended, as a person reads it: a key's row says it.
fn plain(error: &pm_runtime_v8::Error) -> String {
    pm_runtime_v8::plain_error(&error.to_string())
}

/// The network client every agent that talks to a server needs (Aero's
/// Powermove inference too), whether or not the development switch is on.
pub fn attach_network(environment: &mut pm_agents::launch::Environment) {
    environment.net = Some(pm_agents::edge::Reroute::from_env(
        &environment.vars,
        Arc::new(SystemNet),
    ));
}
/// The hosts `pm-agents` gets: the Keychain, the network (provider origins
/// answered by local fakes in a development build that names them), this
/// build's Keychain prefix, and the browser hop.
pub fn attach(environment: &mut pm_agents::launch::Environment) -> Arc<pm_agents::account::Opener> {
    // The app's one Keychain door: a development build named to the local
    // fakes answers from their fake store instead (`cloud::keychain`).
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        environment.secrets = Some(Arc::new(Keychain));
    }
    attach_network(environment);
    environment.keychain_prefix =
        crate::platform::bundle_id().unwrap_or_else(|| "com.powermove.native.dev".into());
    let fake_browser = cfg!(debug_assertions)
        && environment
            .vars
            .get("PM_AGENT_FAKE_BROWSER")
            .is_some_and(|v| v == "1");
    if fake_browser {
        // A development build against local fakes: the sign-in page is a
        // loopback fake that approves at once, so follow it here rather than
        // open the person's browser.
        Arc::new(|url: &str| {
            let url = url.to_owned();
            std::thread::spawn(move || follow_loopback(&url));
            Ok(())
        })
    } else {
        Arc::new(crate::platform::open_sign_in)
    }
}
fn follow_loopback(url: &str) {
    use pm_agents::edge::{Loopback, fetch};
    let mut next = url.to_owned();
    for _ in 0..4 {
        let mut location = None;
        let request = NetRequest {
            method: "GET",
            url: &next,
            headers: &[],
            body: b"",
        };
        let (status, body) = match fetch(&Loopback, &request) {
            Ok(found) => found,
            Err(_) => return,
        };
        // The fake answers a redirect's target in its body's first line.
        if (300..400).contains(&status) {
            location = String::from_utf8(body)
                .ok()
                .and_then(|b| b.lines().next().map(str::to_owned));
        }
        match location {
            Some(target) if target.starts_with("http://127.0.0.1:") => next = target,
            _ => return,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    OpenAi,
    Anthropic,
    /// Settings › Transcription's cloud transcription key.
    ElevenLabs,
}
#[derive(Default)]
struct KeySheet(Option<OpenSheet>);
impl Global for KeySheet {}

/// Opens "Add an API Key" over Settings; Save hands the key to `accounts`
/// (the agents' keys) or to transcription (ElevenLabs).
pub fn open(
    kind: Kind,
    window: pm_shell::OsWindow,
    accounts: Option<Arc<pm_agents::account::Accounts>>,
    cx: &mut App,
) {
    use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
    if cx.try_global::<KeySheet>().is_some_and(|s| s.0.is_some()) {
        return;
    }
    let (title, line) = match kind {
        Kind::OpenAi => (
            "Add an OpenAI API Key",
            here!("Codex saves it in your Keychain. Used by Codex."),
        ),
        Kind::Anthropic => (
            "Add an Anthropic API Key",
            here!("Saved in your Keychain. Claude Code runs on it while signed out of Claude."),
        ),
        Kind::ElevenLabs => (
            "Add an ElevenLabs API Key",
            here!("Saved in your Keychain. With Transcribe in the Cloud on, your audio goes to ElevenLabs on your account."),
        ),
    };
    let mut key = Field::new(
        "key",
        "API Key",
        NativePiece::TextField,
        vec![String::new()],
    );
    key.secure = true;
    key.placeholder = Some(match kind {
        Kind::OpenAi => "sk-…",
        Kind::Anthropic => "sk-ant-…",
        Kind::ElevenLabs => "sk_…",
    });
    let mut surface = Surface::sheet(
        DialogId("provider-key".into()),
        WindowId("settings".into()),
        title,
        vec![key],
        "Save",
    );
    surface.line = Some(line.into());
    surface.buttons = vec![Button::cancel(false), Button::action("Save")];
    let tokens = pm_shell::tokens();
    let open = OpenSheet::present(from_surface(&surface, &tokens), &window, Some("key"));
    let actions = open.actions.clone();
    cx.set_global(KeySheet(Some(open)));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(action) = actions.recv().await {
            let done = cx.update(|cx| {
                let sheet = cx.global_mut::<KeySheet>();
                match action.as_str() {
                    "apply" => {
                        let Some(open) = sheet.0.take() else {
                            return true;
                        };
                        let key = open.text("key").trim().to_owned();
                        open.close();
                        let accounts = accounts.clone();
                        // The Keychain and Codex are worker work, never the main thread's.
                        std::thread::spawn(move || match (kind, accounts) {
                            (Kind::OpenAi, Some(accounts)) => accounts.connect_openai_key(key),
                            (Kind::Anthropic, Some(accounts)) => {
                                if let Err(why) = accounts.set_anthropic_key(key) {
                                    accounts.anthropic_problem(why);
                                }
                            }
                            (Kind::ElevenLabs, _) => {
                                if let Err(why) = crate::transcription::save_cloud_key(&key) {
                                    pm_builtins::speech::set_cloud_key_problem(why);
                                }
                            }
                            _ => {}
                        });
                        true
                    }
                    "cancel" => {
                        if let Some(open) = sheet.0.take() {
                            open.close();
                        }
                        true
                    }
                    _ => false,
                }
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

const CODE_NOTE: &str = "If your browser shows a code, copy all of it and paste it here.";
/// Room kept under the field for what Claude Code may say about a code.
const CODE_NOTE_ROOM: &str = "That doesn’t look like the full code. Copy all of it, including the # in the middle.";
/// A sign-in its code ended, in the sheet's room: Claude Code's first
/// sentence, and what to do (Settings keeps the rest).
fn code_ended(detail: &str) -> String {
    let why = detail.split_once("finish: ").map_or(detail, |(_, why)| why);
    let first = why.split(". ").next().unwrap_or(why).trim_end_matches('.');
    format!("{first}. Sign in again to get a new code.")
}

#[derive(Default)]
struct CodeSheet(Option<OpenSheet>);
impl Global for CodeSheet {}

/// Opens "Enter Your Claude Code" for the sign-in waiting on the browser. It
/// stays up while Claude checks the code, says what was wrong with one, and
/// closes once signed in, however that happened (the browser may come back
/// on its own meanwhile).
pub fn open_code(
    window: pm_shell::OsWindow,
    accounts: Arc<pm_agents::account::Accounts>,
    cx: &mut App,
) {
    use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
    use pm_agents::{
        Provider,
        account::{CodeEntry, State},
    };
    if cx.try_global::<CodeSheet>().is_some_and(|s| s.0.is_some())
        || accounts.status(Provider::Claude).code.is_none()
    {
        return;
    }
    let mut code = Field::new("code", "Code", NativePiece::TextField, vec![String::new()]);
    code.secure = true;
    code.placeholder = Some("Paste the code");
    code.description = Some(CODE_NOTE_ROOM.into());
    let mut surface = Surface::sheet(
        DialogId("sign-in-code".into()),
        WindowId("settings".into()),
        "Enter the Code from Claude",
        vec![code],
        "Sign In",
    );
    surface.buttons = vec![Button::cancel(false), Button::action("Sign In")];
    let tokens = pm_shell::tokens();
    let (muted, danger) = (tokens.colors.muted, tokens.colors.danger);
    let open = OpenSheet::present(from_surface(&surface, &tokens), &window, Some("code"));
    open.describe("code", CODE_NOTE, muted);
    open.enable("apply", false);
    let actions = open.actions.clone();
    cx.set_global(CodeSheet(Some(open)));
    // What the sheet shows follows the sign-in, not the button.
    let follow = accounts.clone();
    let submitted = std::rc::Rc::new(std::cell::Cell::new(false));
    let sent = submitted.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut shown = Some(CodeEntry::Ready);
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let status = follow.status(Provider::Claude);
            // Between the code and who it signed in, Powermove asks who.
            if status.state == State::Checking {
                continue;
            }
            let done = cx.update(|cx| {
                let sheet = cx.global_mut::<CodeSheet>();
                let Some(open) = &sheet.0 else { return true };
                match &status.code {
                    Some(code) => {
                        if shown.as_ref() != Some(code) {
                            match code {
                                CodeEntry::Ready => {}
                                CodeEntry::Checking => {
                                    open.describe("code", "Checking the code…", muted);
                                    open.enable("apply", false);
                                }
                                CodeEntry::Refused(why) => {
                                    open.describe("code", why, danger);
                                    open.enable("apply", !open.text("code").trim().is_empty());
                                }
                            }
                            shown = Some(code.clone());
                        }
                        false
                    }
                    // The code ended the sign-in: say why here, where it was
                    // entered. Any other end (signed in, cancelled) closes.
                    None => {
                        let refused = sent.get() && status.state != State::Connected;
                        if let (true, Some(why)) = (refused, &status.detail) {
                            open.describe("code", &code_ended(why), danger);
                            open.enable("apply", false);
                        } else if let Some(open) = sheet.0.take() {
                            open.close();
                        }
                        true
                    }
                }
            });
            if done {
                break;
            }
        }
    })
    .detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(action) = actions.recv().await {
            let done = cx.update(|cx| {
                let sheet = cx.global_mut::<CodeSheet>();
                let Some(open) = &sheet.0 else { return true };
                match action.as_str() {
                    "changed:code" => {
                        let takes = matches!(
                            accounts.status(Provider::Claude).code,
                            Some(CodeEntry::Ready | CodeEntry::Refused(_))
                        );
                        open.enable("apply", takes && !open.text("code").trim().is_empty());
                        false
                    }
                    "apply" => {
                        match accounts.submit_sign_in_code(Provider::Claude, &open.text("code")) {
                            Ok(()) => submitted.set(true),
                            Err(why) => open.describe("code", &why, danger),
                        }
                        false
                    }
                    "cancel" => {
                        if let Some(open) = sheet.0.take() {
                            open.close();
                        }
                        true
                    }
                    _ => false,
                }
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_code_that_ended_the_sign_in_reads_short_in_the_sheet() {
        assert_eq!(
            super::code_ended(
                "Claude sign-in didn’t finish: That code wasn't accepted. It may be incomplete, expired, already used, or from an earlier sign-in attempt. Sign in again to get a new code."
            ),
            "That code wasn't accepted. Sign in again to get a new code."
        );
        assert_eq!(
            super::code_ended("Claude sign-in timed out. Try again."),
            "Claude sign-in timed out. Sign in again to get a new code."
        );
    }
}
