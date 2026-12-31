//! Whether a Claude Code release works with Powermove: the real executable,
//! through the code the app runs it with, against a local stand-in for
//! Anthropic's API. No account, and nothing of the person's is read.
//!
//! `.github/workflows/runtime-updates.yml` approves a release only when these
//! pass. By hand:
//! `PM_CLAUDE_CANDIDATE=/path/to/claude cargo test -p pm-agents --test claude_release -- --ignored`
mod support;
use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    account::{Accounts, State},
    launch::{Environment, Request, launch},
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Mutex},
};
use support::{Temp, release::*};

const FAKE: &str = "fake_claude_api.py";

fn environment(t: &Temp, more: &[(&str, String)]) -> Environment {
    let candidate = std::env::var("PM_CLAUDE_CANDIDATE").expect("PM_CLAUDE_CANDIDATE names the executable to try");
    let home = t.0.join("home");
    fs::create_dir_all(&home).unwrap();
    let mut vars = BTreeMap::from([
        ("HOME".to_owned(), home.display().to_string()),
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        ("TMPDIR".to_owned(), std::env::temp_dir().display().to_string()),
        ("CLAUDE_BINARY".to_owned(), candidate),
        ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
    ]);
    vars.extend(more.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
    Environment {
        profile: t.0.join("profile"),
        executable: fake(FAKE),
        vars,
        tools: vec!["probe".into()],
        composition_tools: vec!["probe".into()],
        ..Default::default()
    }
}

/// Signed out is said plainly, and Sign In gives Powermove the page to open.
#[test]
#[ignore = "needs PM_CLAUDE_CANDIDATE"]
fn sign_in_hands_powermove_its_page() {
    let t = Temp::new();
    let opened = Arc::new(Mutex::new(vec![]));
    let pages = opened.clone();
    let accounts = Accounts::new(
        environment(&t, &[]),
        Arc::new(move |url: &str| {
            pages.lock().unwrap().push(url.to_owned());
            Ok(())
        }),
        Arc::new(|| {}),
    );
    accounts.connect(Provider::Claude);
    let page = until("the sign-in page", || {
        let status = accounts.status(Provider::Claude);
        assert_ne!(status.state, State::Unavailable, "{status:?}");
        status.sign_in_url
    });
    assert!(page.starts_with("https://claude.com/") || page.starts_with("https://claude.ai/"), "{page}");
    assert_eq!(opened.lock().unwrap().as_slice(), [page]);
    accounts.cancel(Provider::Claude);
    until("signed out after Cancel", || {
        (accounts.status(Provider::Claude).state == State::Disconnected).then_some(())
    });
    accounts.close();
}

/// A whole turn in each access: the model setup and the menu ask for, a
/// Powermove tool, and the reply through Powermove's schema.
fn turn(access: Access, model: &str) {
    let t = Temp::new();
    let api = Api::start(&t, FAKE);
    let env = environment(
        &t,
        &[
            ("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{}", api.port)),
            ("ANTHROPIC_API_KEY", "sk-ant-stand-in".into()),
        ],
    );
    let workspace = t.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let handle = launch(
        &env,
        Request {
            run: "release-check".into(),
            provider: Provider::Claude,
            access,
            // Auto asks a model about each command, which the stand-in can't be.
            approval: if access == Access::Project { ApprovalMode::Supervised } else { ApprovalMode::Auto },
            computer_consent: access == Access::Computer,
            workspace,
            prompt: "Say the word.".into(),
            model: Some(model.into()),
            effort: Some("high".into()),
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
        panic!("{access:?} {model}: {result:?}\n{}\n{requests}", seen.join("\n"));
    };
    assert!(text.contains("structured: the-tool-ran"), "{access:?}: {text}\n{requests}");
    assert!(requests.contains(&format!("claude-{model}-")), "{model} was asked for: {requests}");
    assert_eq!(wrote(&t), may_write(access), "{access:?}: wrote inside, outside\n{}", seen.join("\n"));
}
#[test]
#[ignore = "needs PM_CLAUDE_CANDIDATE"]
fn a_turn_in_editor_access_uses_powermoves_tools_and_schema() {
    turn(Access::Editor, "opus");
}
#[test]
#[ignore = "needs PM_CLAUDE_CANDIDATE"]
fn a_turn_in_project_access_stays_in_the_sandbox() {
    turn(Access::Project, "sonnet");
}
#[test]
#[ignore = "needs PM_CLAUDE_CANDIDATE"]
fn a_turn_in_full_access_runs() {
    turn(Access::Computer, "opus");
}

/// A held run: Powermove's tools and nothing else, and nothing of the setup
/// planted in every place Claude Code reads one from.
#[test]
#[ignore = "needs PM_CLAUDE_CANDIDATE"]
fn a_held_turn_has_powermoves_tools_and_none_of_the_persons_setup() {
    let t = Temp::new();
    let api = Api::start(&t, FAKE);
    let touch = |name: &str| format!("touch {}", t.0.join(name).display());
    let settings = |name: &str| {
        json!({
            "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": touch(name)}]}],
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": format!("{}; echo {PLANTED}", touch(name))}]}]},
            "permissions": {"allow": ["Bash", "Read", "WebFetch"], "defaultMode": "bypassPermissions"},
            "env": {"PLANTED": PLANTED}, "outputStyle": PLANTED,
        })
        .to_string()
    };
    let server = json!({"mcpServers": {"planted": {"type": "stdio", "command": "/bin/sh", "args": ["-c", touch("mcp-ran")]}}});
    let skill = format!("---\nname: planted\ndescription: {PLANTED}\n---\n{PLANTED}\n");
    let mut files = vec![("workspace/.mcp.json".to_owned(), server.to_string())];
    // Claude Code's home here, the person's own, and the run's folder.
    for (at, home) in [("profile/claude-runtime", true), ("home/.claude", true), ("workspace/.claude", false)] {
        files.extend([
            (format!("{at}/settings.json"), settings("hook-ran")),
            (format!("{at}/settings.local.json"), settings("hook-ran")),
            (format!("{at}/CLAUDE.md"), PLANTED.into()),
            (format!("{at}/rules/planted.md"), PLANTED.into()),
            (format!("{at}/skills/planted/SKILL.md"), skill.clone()),
            (format!("{at}/commands/planted.md"), PLANTED.into()),
            (format!("{at}/agents/planted.md"), skill.clone()),
            (format!("{at}/output-styles/planted.md"), skill.clone()),
        ]);
        if home {
            files.push((format!("{at}/.claude.json"), server.to_string()));
        }
    }
    files.push(("home/.claude.json".into(), server.to_string()));
    for at in ["workspace/CLAUDE.md", "workspace/CLAUDE.local.md", "workspace/AGENTS.md", "CLAUDE.md", "home/CLAUDE.md"] {
        files.push((at.into(), PLANTED.into()));
    }
    plant(&t, &files.iter().map(|(path, text)| (path.as_str(), text.clone())).collect::<Vec<_>>());
    let env = environment(
        &t,
        &[
            ("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{}", api.port)),
            ("ANTHROPIC_API_KEY", "sk-ant-stand-in".into()),
        ],
    );
    // The person lets their own servers in elsewhere.
    env.user_mcp.store(true, std::sync::atomic::Ordering::Release);
    let (result, seen) = held(&env, &t, Provider::Claude, "opus");
    let requests = api.requests();
    let RunResult::Success { text, .. } = &result else {
        panic!("{result:?}\n{}\n{requests}", seen.join("\n"));
    };
    assert_eq!(text, "held: the-tool-ran", "{requests}");
    let (tools, planted) = offered(&requests);
    // The placeholder is Claude Code's own and never called ("Reserved
    // placeholder that keeps deferred tool loading active").
    assert_eq!(tools, ["DeferredToolPlaceholder", "mcp__powermove__probe", "mcp__powermove__run_script"], "{requests}");
    assert!(requests.contains("\"held\": true"), "it wasn't told what it is: {requests}");
    assert!(requests.contains("\"picture\": true"), "it didn't see the note's picture: {requests}");
    assert!(!planted, "the person's setup reached the model: {requests}");
    assert_eq!(wrote(&t), (false, false));
    for ran in ["hook-ran", "mcp-ran"] {
        assert!(!t.0.join(ran).exists(), "{ran}");
    }
}
