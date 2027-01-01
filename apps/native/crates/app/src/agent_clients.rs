//! Settings › Accounts › Other Agent Apps (A02/S070): add Powermove to an
//! agent app on this Mac so it can drive Powermove's tools on its own plan,
//! or take it out again; Copy Setup for any other MCP app. Registration is
//! `pm-mcp`'s (`registration.rs`): reviewed, never at launch, never replacing
//! an entry set up by hand. Adding to Claude asks first with a native alert,
//! and the answer is recorded once in the profile (`client_consent`).
//! Development builds may name a scratch home (`--dev-agent-home`) so a
//! review never edits the owner's real agent apps.
use gpui::{App, AsyncApp, Global};
use pm_mcp::registration::{Action, Consent, Registration, RegistrationConsent, Review};
use pm_services::surfaces::client_consent::{Answer, ConsentStore, RecordWork, Recorded};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The home whose agent apps are registered: the person's, or a development
/// build's scratch folder.
fn home() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dev) = std::env::var_os("PM_DEV_AGENT_HOME") {
        return Some(PathBuf::from(dev));
    }
    std::env::var_os("HOME").map(PathBuf::from)
}
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
/// Discovers a `claude` CLI binary for registering Powermove in Claude Code:
/// Powermove's own managed/bundled runtime first, then the user's installed
/// Claude Code CLI (macOS GUI apps do not inherit the user's shell PATH).
fn claude_binary(profile: &Path, home: &Path) -> Option<PathBuf> {
    let environment = pm_agents::launch::Environment::current(profile.to_owned(), vec![], vec![]);
    if let Some(claude) = environment.binary(pm_agents::runtime::Runtime::Claude) {
        return Some(claude);
    }
    let home_candidates = [
        home.join(".local/bin/claude"),
        home.join(".claude/local/claude"),
        home.join(".volta/bin/claude"),
        home.join(".bun/bin/claude"),
        home.join(".npm-global/bin/claude"),
        home.join(".asdf/shims/claude"),
    ];
    let path_candidates = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|dir| dir.join("claude"));
    let system_candidates = [
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ];
    home_candidates
        .into_iter()
        .chain(path_candidates)
        .chain(system_candidates)
        .find(|path| executable(path))
}
fn claude_path(claude: &Path) -> String {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(parent) = claude.parent() {
        push(parent.to_owned());
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            push(dir);
        }
    }
    for standard in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        push(PathBuf::from(standard));
    }
    std::env::join_paths(dirs)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
/// `pm-mcp` registration for this app and profile.
pub fn registration(
    profile: &Path,
    home: &Path,
    applications: &Path,
    executable: PathBuf,
) -> Result<Registration, String> {
    let mut registration = Registration::new(
        home.to_owned(),
        profile.to_owned(),
        executable,
        applications.to_owned(),
    )
    .map_err(|e| e.to_string())?;
    // Claude Code edits its own settings through its CLI, run with this home.
    if let Some(claude) = claude_binary(profile, home) {
        let vars = BTreeMap::from([
            ("HOME".to_owned(), home.display().to_string()),
            ("PATH".to_owned(), claude_path(&claude)),
        ]);
        registration.claude_cli = Some(Arc::new(pm_mcp::registration_cli::NativeClaudeCli::new(
            claude,
            home.to_owned(),
            vars,
        )));
    }
    Ok(registration)
}
fn system(profile: &Path) -> Result<Registration, String> {
    let home = home().ok_or("Powermove’s home folder is unknown.")?;
    let applications = if std::env::var_os("PM_DEV_AGENT_HOME").is_some() && cfg!(debug_assertions)
    {
        home.join("Applications")
    } else {
        PathBuf::from("/Applications")
    };
    let executable = program().map_err(|e| e.to_string())?;
    registration(profile, &home, &applications, executable)
}
/// What an agent app starts: this program, and the Linux package's launcher
/// rather than the `.bin` beside it, which finds no library by itself.
fn program() -> std::io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    Ok(if cfg!(target_os = "linux") && program.extension().is_some_and(|e| e == "bin") {
        program.with_extension("")
    } else {
        program
    })
}
/// `install-desktop --remove` starts the app with this: Powermove goes out of
/// every agent app it was added to. What was set up by hand stays.
#[cfg(target_os = "linux")]
pub const LEAVE: &str = "--leave-agent-apps";
#[cfg(target_os = "linux")]
pub fn leave() -> Result<(), String> {
    let profile = pm_environment::folders().data.join(pm_environment::PROFILE_FOLDER);
    if !profile.is_dir() {
        return Ok(());
    }
    let registration = system(&profile)?;
    let info = registration.inspect();
    for client in info["clients"].as_array().into_iter().flatten() {
        let name = client["name"].as_str().unwrap_or_default();
        if client["state"] != "connected" {
            continue;
        }
        match change(&registration, client["id"].as_str().unwrap_or_default(), false) {
            Ok(_) => println!("Powermove is out of {name}."),
            Err(error) => println!("Powermove is still in {name}. {error}"),
        }
    }
    Ok(())
}
/// The person approved this exact review in the native alert, on main.
struct Approved;
impl RegistrationConsent for Approved {
    fn ask(&self, _: &Review) -> pm_mcp::Result<Consent> {
        Ok(Consent::Approved)
    }
}
/// The once-only Claude answer, in `<profile>/agent-clients.json`.
pub struct ProfileConsent(pub PathBuf);
impl ConsentStore for ProfileConsent {
    fn record_once(&mut self, key: &str, answer: Answer) -> pm_services::Result<Recorded> {
        let path = self.0.join("agent-clients.json");
        let mut stored: Value = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| json!({}));
        if let Ok(previous) = serde_json::from_value::<Answer>(stored[key].clone()) {
            return Ok(Recorded {
                answer: previous,
                fresh: false,
            });
        }
        stored[key] = serde_json::to_value(answer).unwrap_or_default();
        std::fs::write(&path, stored.to_string())?;
        Ok(Recorded {
            answer,
            fresh: true,
        })
    }
}
/// Adds or removes Powermove in one app; the sentence for its row.
pub fn change(registration: &Registration, id: &str, add: bool) -> Result<String, String> {
    let action = if add {
        Action::Connect
    } else {
        Action::Disconnect
    };
    let plan = registration
        .prepare(id, action)
        .map_err(|e| e.to_string())?;
    let applied = registration
        .apply(plan, Some(&Approved))
        .map_err(|e| e.to_string())?;
    Ok(if add { applied.next } else { "Removed.".into() })
}

struct Clients {
    profile: PathBuf,
    info: Value,
    notes: BTreeMap<String, String>,
    errors: BTreeMap<String, String>,
    busy: Option<String>,
    revision: u64,
}
impl Global for Clients {}
pub fn init(profile: PathBuf, cx: &mut App) {
    if cx.has_global::<Clients>() {
        return;
    }
    cx.set_global(Clients {
        profile,
        info: Value::Null,
        notes: BTreeMap::new(),
        errors: BTreeMap::new(),
        busy: None,
        revision: 1,
    });
    refresh(cx);
}
/// Which agent apps are on this Mac and whether Powermove is in each (off main).
pub fn refresh(cx: &mut App) {
    let profile = cx.global::<Clients>().profile.clone();
    let task = cx
        .background_executor()
        .spawn(async move { system(&profile).map(|r| r.inspect()) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let info = task.await;
        cx.update(|cx| {
            let clients = cx.global_mut::<Clients>();
            match info {
                Ok(info) => clients.info = info,
                Err(error) => {
                    clients.info = Value::Null;
                    clients.notes.insert("other".into(), error);
                }
            }
            changed(cx);
        });
    })
    .detach();
}
fn changed(cx: &mut App) {
    cx.global_mut::<Clients>().revision += 1;
    // Deferred: a command arrives inside its editor's update, and every
    // editor (that one too) republishes Settings.
    cx.defer(|cx| {
        for editor in crate::entry::editors(cx) {
            editor.update(cx, |c, cx| c.update_builtins(cx));
        }
    });
}
/// Settings › Accounts reads this through the built-in facts.
pub fn fact(cx: &App) -> Value {
    let Some(c) = cx.try_global::<Clients>() else {
        return Value::Null;
    };
    json!({"revision":c.revision,"clients":c.info["clients"],"notes":c.notes,"errors":c.errors,"busy":c.busy})
}
/// A row's Add Powermove / Remove. Adding to Claude asks first.
pub fn request(id: String, add: bool, window: pm_shell::OsWindow, cx: &mut App) {
    if !cx.has_global::<Clients>() || cx.global::<Clients>().busy.is_some() {
        return;
    }
    if add && id == "claude-desktop" {
        use crate::alert::{Alert, Button};
        let rx = Alert::new(
            "Add Powermove to Claude?",
            "Claude can then use Powermove’s tools on your Claude plan. Powermove changes only its own entry in Claude’s settings.",
            vec![Button::new("Add Powermove", true).default(), Button::new("Cancel", false).cancel()],
        )
        .sheet(&window);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let accepted = rx.recv().await == Ok(Some(true));
            cx.update(|cx| {
                // The answer is recorded once (S070), before any write.
                let profile = cx.global::<Clients>().profile.clone();
                let answer = if accepted {
                    Answer::Added
                } else {
                    Answer::Declined
                };
                let _ = RecordWork {
                    ticket: pm_services::surfaces::Flight::default().start(),
                    answer,
                }
                .run(&mut ProfileConsent(profile));
                if accepted {
                    run(id, true, cx);
                }
            });
        })
        .detach();
        return;
    }
    run(id, add, cx);
}
fn run(id: String, add: bool, cx: &mut App) {
    let clients = cx.global_mut::<Clients>();
    clients.busy = Some(id.clone());
    clients.errors.remove(&id);
    clients.notes.remove(&id);
    let profile = clients.profile.clone();
    changed(cx);
    let task = cx.background_executor().spawn({
        let id = id.clone();
        async move { system(&profile).and_then(|r| change(&r, &id, add)) }
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = task.await;
        cx.update(|cx| {
            let clients = cx.global_mut::<Clients>();
            clients.busy = None;
            match result {
                Ok(note) => {
                    clients.errors.remove(&id);
                    clients.notes.insert(id, note);
                }
                Err(error) => {
                    clients.notes.remove(&id);
                    clients.errors.insert(id, error);
                }
            }
            refresh(cx);
        });
    })
    .detach();
}
/// Any Other Agent › Copy Setup: the standard MCP entry most apps accept.
pub fn copy_setup(cx: &mut App) {
    let Ok(executable) = program() else {
        return;
    };
    let text = serde_json::to_string_pretty(&json!({"mcpServers":{(pm_environment::MCP_NAME):{
        "command": executable, "args": [pm_services::surfaces::agent_clients::MCP_FLAG]}}}))
    .unwrap_or_default();
    #[cfg(not(target_os = "macos"))]
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
        use objc2_foundation::NSString;
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        board.setString_forType(&NSString::from_str(&text), unsafe {
            NSPasteboardTypeString
        });
    }
    if cx.has_global::<Clients>() {
        cx.global_mut::<Clients>()
            .notes
            .insert("other".into(), "Copied.".into());
        changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{change, registration};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn claude_code_registration_uses_installed_cli_without_managed_runtime() {
        let home = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let applications = home.path().join("Applications");
        let bin_dir = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_claude = bin_dir.join("claude");
        std::fs::write(
            &fake_claude,
            r#"#!/bin/sh
set -eu
cfg="$HOME/.claude.json"
cmd="${1:-}"
sub="${2:-}"
if [ "$cmd" != "mcp" ]; then exit 2; fi
if [ "$sub" = "add" ]; then
  /usr/bin/python3 -c '
import json, os, sys
cfg = os.path.join(os.environ["HOME"], ".claude.json")
data = json.load(open(cfg)) if os.path.exists(cfg) else {}
idx = sys.argv.index("--")
exe, flag = sys.argv[idx + 1], sys.argv[idx + 2]
data.setdefault("mcpServers", {})[sys.argv[idx - 1]] = {"type": "stdio", "command": exe, "args": [flag], "env": {}}
json.dump(data, open(cfg, "w"))
' "$@"
elif [ "$sub" = "remove" ]; then
  /usr/bin/python3 -c '
import json, os, sys
cfg = os.path.join(os.environ["HOME"], ".claude.json")
data = json.load(open(cfg)) if os.path.exists(cfg) else {}
data.get("mcpServers", {}).pop(sys.argv[-1], None)
json.dump(data, open(cfg, "w"))
' "$@"
else
  exit 2
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(home.path().join(".claude.json"), "{}\n").unwrap();

        let exe = std::path::PathBuf::from("/Applications/Powermove.app/Contents/MacOS/Powermove");
        let r = registration(profile.path(), home.path(), &applications, exe).unwrap();
        assert!(r.claude_cli.is_some());
        change(&r, "claude-code", true).unwrap();
        let after_add: serde_json::Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".claude.json")).unwrap())
                .unwrap();
        assert!(after_add["mcpServers"][pm_environment::MCP_NAME].is_object());

        assert_eq!(change(&r, "claude-code", false).unwrap(), "Removed.");
        let after_remove: serde_json::Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".claude.json")).unwrap())
                .unwrap();
        assert!(after_remove["mcpServers"].get(pm_environment::MCP_NAME).is_none());
    }
}
