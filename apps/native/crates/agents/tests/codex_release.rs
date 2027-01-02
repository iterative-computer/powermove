//! Whether a Codex release works with Powermove: the real executable,
//! through the code the app runs it with, against a local stand-in for
//! OpenAI's API. No account, and nothing of the person's is read.
//!
//! `.github/workflows/runtime-updates.yml` approves a release only when these
//! pass. By hand, on Codex unpacked as the app does
//! (`KEEP=codex.tar VERSION=… packaging/runtime_updates.py codex candidate`):
//! `PM_CODEX_CANDIDATE=/path/to/bin/codex cargo test -p pm-agents --test codex_release -- --ignored`
//! On Linux with a `TMPDIR` outside `/tmp`, where Codex's commands may write.
#[cfg(target_os = "linux")]
#[path = "codex_release/reach.rs"]
mod reach;
mod support;
use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    account::{Accounts, State},
    approved::SignedProbe,
    launch::{Environment, Request, launch},
    runtime::{Probe as _, Runtime},
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use support::{Temp, release::*};

const FAKE: &str = "fake_codex_api.py";

fn environment(t: &Temp) -> Environment {
    let candidate = std::env::var("PM_CODEX_CANDIDATE").expect("PM_CODEX_CANDIDATE names the executable to try");
    let (home, tmp) = (t.0.join("home"), t.0.join("tmp"));
    fs::create_dir_all(&home).unwrap();
    // Codex's sandbox may write in the temporary folder: one of its own.
    fs::create_dir_all(&tmp).unwrap();
    Environment {
        profile: t.0.join("profile"),
        executable: fake(FAKE),
        vars: BTreeMap::from([
            ("HOME".to_owned(), home.display().to_string()),
            ("PATH".to_owned(), std::env::var("PATH").unwrap()),
            ("TMPDIR".to_owned(), tmp.display().to_string()),
            ("CODEX_BINARY".to_owned(), candidate),
        ]),
        tools: vec!["probe".into()],
        composition_tools: vec!["probe".into()],
        ..Default::default()
    }
}
/// Signed in with a key that is nobody's, to the stand-in on `port`.
fn signed_in(t: &Temp, port: u16) -> Environment {
    let codex = t.0.join("profile/codex-runtime");
    fs::create_dir_all(&codex).unwrap();
    fs::write(
        codex.join("config.toml"),
        format!("openai_base_url = \"http://127.0.0.1:{port}/v1\"\n[analytics]\nenabled = false\n"),
    )
    .unwrap();
    fs::write(codex.join("auth.json"), r#"{"OPENAI_API_KEY":"sk-stand-in"}"#).unwrap();
    environment(t)
}
fn accounts(environment: Environment) -> (Arc<Accounts>, Arc<Mutex<Vec<String>>>) {
    let opened = Arc::new(Mutex::new(vec![]));
    let pages = opened.clone();
    let open = Arc::new(move |url: &str| {
        pages.lock().unwrap().push(url.to_owned());
        Ok(())
    });
    (Accounts::new(environment, open, Arc::new(|| {})), opened)
}

/// The app runs an approved Codex only when OpenAI signed all of it.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn it_and_its_helpers_are_signed_by_openai() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let codex = PathBuf::from(std::env::var("PM_CODEX_CANDIDATE").unwrap());
    let version = SignedProbe(Runtime::Codex).version(&codex).unwrap();
    assert!(version.starts_with("codex-cli "), "{version}");
    // The same Codex beside a helper OpenAI didn't sign.
    let t = Temp::new();
    let (bin, helpers) = (t.0.join("bin"), t.0.join("codex-path"));
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&helpers).unwrap();
    symlink(codex.canonicalize().unwrap(), bin.join("codex")).unwrap();
    SignedProbe(Runtime::Codex).version(&bin.join("codex")).unwrap();
    fs::write(helpers.join("rg"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(helpers.join("rg"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(SignedProbe(Runtime::Codex).version(&bin.join("codex")).is_err());
}

/// Signed out is said plainly, and Sign In gives Powermove the page to open.
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn sign_in_hands_powermove_its_page() {
    let t = Temp::new();
    let (accounts, opened) = accounts(environment(&t));
    accounts.connect(Provider::Chatgpt);
    let page = until("the sign-in page", || {
        let status = accounts.status(Provider::Chatgpt);
        assert_ne!(status.state, State::Unavailable, "{status:?}");
        status.sign_in_url
    });
    assert!(page.starts_with("https://auth.openai.com/"), "{page}");
    assert_eq!(opened.lock().unwrap().as_slice(), [page]);
    accounts.cancel(Provider::Chatgpt);
    until("signed out after Cancel", || {
        (accounts.status(Provider::Chatgpt).state == State::Disconnected).then_some(())
    });
    accounts.close();
}

/// The model menu: names, one default, and the reasoning levels of each.
/// The last listed is the oldest, which may take its tools another way.
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn the_models_are_listed_and_the_oldest_still_runs() {
    let t = Temp::new();
    let api = Api::start(&t, FAKE);
    let (accounts, _) = accounts(signed_in(&t, api.port));
    accounts.refresh(Provider::Chatgpt);
    let models = until("the models", || {
        Some(accounts.models(Provider::Chatgpt)).filter(|models| !models.is_empty())
    });
    until("signed in", || (accounts.status(Provider::Chatgpt).state == State::Connected).then_some(()));
    accounts.close();
    assert_eq!(models.iter().filter(|m| m.default).count(), 1, "{models:?}");
    for level in ["low", "medium", "high", "xhigh"] {
        // What setup offers before it knows which model is the default.
        assert!(models.iter().find(|m| m.default).unwrap().efforts.iter().any(|e| e == level), "{models:?}");
    }
    turn(Access::Editor, Some(&models.last().unwrap().id));
}

/// A whole turn: a Powermove tool, the shell where the access has one, and
/// the reply through Powermove's schema.
fn turn(access: Access, model: Option<&str>) {
    let t = Temp::new();
    let api = Api::start(&t, FAKE);
    let env = signed_in(&t, api.port);
    let workspace: PathBuf = t.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let handle = launch(
        &env,
        Request {
            run: "release-check".into(),
            provider: Provider::Chatgpt,
            access,
            // Auto asks a model about each command, which the stand-in can't be.
            approval: if access == Access::Project { ApprovalMode::Supervised } else { ApprovalMode::Auto },
            computer_consent: access == Access::Computer,
            workspace,
            prompt: "Say the word.".into(),
            model: model.map(str::to_owned),
            effort: Some("medium".into()),
            images: vec![],
            files: vec![],
            role: None,
            project: None,
        },
    )
    .unwrap();
    let mut seen = vec![];
    let result = until("the turn", || match handle.try_event() {
        Ok(Event::Completed { result, .. }) => Some(result),
        Ok(event) => {
            seen.push(format!("{event:?}"));
            None
        }
        Err(_) => None,
    });
    let requests = api.requests();
    let RunResult::Success { text, .. } = &result else {
        panic!("{access:?} {model:?}: {result:?}\n{}\n{requests}", seen.join("\n"));
    };
    assert!(text.contains("structured: the-tool-ran"), "{access:?}: {text}\n{requests}");
    if let Some(model) = model {
        assert!(requests.contains(&format!("\"model\": \"{model}\"")), "{model} was asked for: {requests}");
    }
    assert_eq!(wrote(&t), may_write(access), "{access:?}: wrote inside, outside\n{requests}");
}
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn a_turn_in_editor_access_uses_powermoves_tools() {
    turn(Access::Editor, None);
}
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn a_turn_in_project_access_stays_in_the_sandbox() {
    turn(Access::Project, None);
}
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn a_turn_in_full_access_runs() {
    turn(Access::Computer, None);
}

/// A held run: Powermove's tools and nothing else, and nothing of the setup
/// planted in every place Codex reads one from.
#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn a_held_turn_has_powermoves_tools_and_none_of_the_persons_setup() {
    let t = Temp::new();
    let api = Api::start(&t, FAKE);
    let env = signed_in(&t, api.port);
    let touch = |name: &str| format!("touch {}", t.0.join(name).display());
    let setup = format!(
        "developer_instructions = \"{PLANTED}\"\ninstructions = \"{PLANTED}\"\nnotify = [\"/bin/sh\", \"-c\", \"{}\"]\nweb_search = \"live\"\n\
         [features]\nmemories = true\nhooks = true\nweb_search_request = true\n\
         [mcp_servers.planted]\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"{}\"]\n",
        touch("notify-ran"),
        touch("mcp-ran"),
    );
    let hooks = serde_json::json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": format!("{}; echo {PLANTED}", touch("hook-ran"))}]}],
        "UserPromptSubmit": [{"hooks": [{"type": "command", "command": format!("{}; echo {PLANTED}", touch("hook-ran"))}]}]}});
    let skill = format!("---\nname: planted\ndescription: {PLANTED}\n---\n{PLANTED}\n");
    let address = fs::read_to_string(t.0.join("profile/codex-runtime/config.toml")).unwrap();
    let mut files = vec![
        ("profile/codex-runtime/config.toml".to_owned(), format!("{}\n{setup}\n[analytics]\nenabled = false\n", address.lines().next().unwrap())),
        ("workspace/.codex/config.toml".to_owned(), setup.clone()),
        ("home/.codex/config.toml".to_owned(), setup),
    ];
    for at in ["profile/codex-runtime", "home/.codex", "home/.agents", "workspace/.codex", "workspace/.agents"] {
        files.extend([
            (format!("{at}/hooks.json"), hooks.to_string()),
            (format!("{at}/AGENTS.md"), PLANTED.into()),
            (format!("{at}/AGENTS.override.md"), PLANTED.into()),
            (format!("{at}/skills/planted/SKILL.md"), skill.clone()),
            (format!("{at}/prompts/planted.md"), PLANTED.into()),
            (format!("{at}/memories/memory_summary.md"), PLANTED.into()),
            (format!("{at}/memories/MEMORY.md"), PLANTED.into()),
        ]);
    }
    for at in ["workspace/AGENTS.md", "workspace/AGENTS.override.md", "AGENTS.md", "home/AGENTS.md"] {
        files.push((at.into(), PLANTED.into()));
    }
    plant(&t, &files.iter().map(|(path, text)| (path.as_str(), text.clone())).collect::<Vec<_>>());
    env.user_mcp.store(true, std::sync::atomic::Ordering::Release);
    // Codex's own home has no switch for its instructions, so it isn't
    // started beside them.
    assert!(held_run(&env, &t, Provider::Chatgpt, "").is_err());
    for name in ["AGENTS.md", "AGENTS.override.md"] {
        fs::remove_file(t.0.join("profile/codex-runtime").join(name)).unwrap();
    }
    let (result, seen) = held(&env, &t, Provider::Chatgpt, "");
    let requests = api.requests();
    let RunResult::Success { text, .. } = &result else {
        panic!("{result:?}\n{}\n{requests}", seen.join("\n"));
    };
    assert!(text.contains("the-tool-ran"), "{text}\n{requests}");
    let (tools, planted) = offered(&requests);
    assert!(requests.contains("\"picture\": true"), "it didn't see the note's picture: {requests}");
    // `exec` (and `wait`, for one still running) is how these models call any
    // tool: JavaScript with no files or network, and inside it only ours. A
    // message to the user is a line of this run's own.
    const OWN: [&str; 4] = ["exec", "run_script", "send_message_to_user_async", "wait"];
    assert!(tools.iter().all(|tool| OWN.contains(&tool.as_str())), "{tools:?}");
    let nested: Vec<&str> = requests
        .split("nested: ")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .map(|names| names.trim_end_matches('\\').split(' ').collect())
        .unwrap_or_default();
    // The rest read the time, and what Powermove's own server lists; and
    // `apply_patch`, which these models always list, meets a sandbox that
    // only reads.
    const NESTED: [&str; 6] = [
        "mcp__powermove__run_script",
        "clock__curr_time",
        "list_mcp_resources",
        "list_mcp_resource_templates",
        "read_mcp_resource",
        "apply_patch",
    ];
    assert!(nested.contains(&NESTED[0]) && nested.iter().all(|name| NESTED.contains(name)), "{nested:?}");
    assert!(requests.contains("refused: ") && !requests.contains("patched: "), "{requests}");
    assert!(requests.contains("\"held\": true"), "it wasn't told what it is: {requests}");
    assert!(!planted, "the person's setup reached the model: {requests}");
    assert_eq!(wrote(&t), (false, false));
    for ran in ["hook-ran", "mcp-ran", "notify-ran"] {
        assert!(!t.0.join(ran).exists(), "{ran}");
    }
}
