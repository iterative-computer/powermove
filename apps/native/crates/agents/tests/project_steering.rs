mod support;

use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    launch::{self, Environment, Request},
    transport::{Action, Handle},
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};
use support::Temp;

fn start(temp: &Temp, scenario: &str, access: Access) -> Handle {
    start_with(temp, scenario, access, None)
}

/// `start`, with the person's own MCP servers turned on when `home` names
/// their home folder.
fn start_with(
    temp: &Temp,
    scenario: &str,
    access: Access,
    home: Option<&std::path::Path>,
) -> Handle {
    let runtime = temp.0.join("fake-codex");
    fs::write(&runtime, include_str!("../fixtures/project-runtime.py")).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let mut env = Environment {
        profile: temp.0.join("profile"),
        vars: BTreeMap::from([
            (
                "CODEX_BINARY".into(),
                runtime.to_string_lossy().into_owned(),
            ),
            ("PM_TEST_SCENARIO".into(), scenario.into()),
            ("PM_AGENT_FAKE_SANDBOX".into(), "1".into()),
        ]),
        ..Default::default()
    };
    if let Some(home) = home {
        env.vars
            .insert("HOME".into(), home.to_string_lossy().into_owned());
        env.user_mcp
            .store(true, std::sync::atomic::Ordering::Release);
    }
    launch::launch(
        &env,
        Request {
            run: "run".into(),
            prompt: "Keep the original brief".into(),
            provider: Provider::Chatgpt,
            access,
            approval: ApprovalMode::Supervised,
            computer_consent: access == Access::Computer,
            workspace: temp.0.clone(),
            model: None,
            effort: None,
            images: vec![],
            role: None,
            files: vec![],
            project: None,
        },
    )
    .unwrap()
}

fn await_event(handle: &Handle, matches: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut observed = Vec::new();
    while Instant::now() < deadline {
        match handle.try_event() {
            Ok(event) if matches(&event) => return event,
            Ok(event) => observed.push(event),
            Err(std::sync::mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
        }
    }
    panic!("Expected event did not arrive: {observed:?}");
}

fn steer_twice(handle: &Handle) {
    let receipts: Vec<_> = ["Make it blue", "Keep it short"]
        .into_iter()
        .map(|prompt| {
            handle
                .send_checked(Action::Steer {
                    run: "run".into(),
                    prompt: prompt.into(),
                    images: vec![],
                })
                .ok()
                .unwrap()
        })
        .collect();
    for receipt in receipts {
        assert!(receipt.recv_timeout(Duration::from_secs(2)).unwrap());
    }
}

fn completed(handle: &Handle) -> RunResult {
    match await_event(handle, |event| matches!(event, Event::Completed { .. })) {
        Event::Completed { run, result } => {
            assert_eq!(run, "run");
            result
        }
        _ => unreachable!(),
    }
}

fn assert_blue_reply(handle: &Handle, access: Access) {
    let RunResult::Success {
        text,
        access: actual,
        ..
    } = completed(handle)
    else {
        panic!("Expected a successful steered result");
    };
    assert_eq!(actual, access);
    assert_eq!(launch::reply_text(&text), "Short blue answer");
}

fn await_tool(handle: &Handle) {
    await_event(handle, |event| {
        matches!(event,
        Event::Trace { value, .. } if value["kind"] == "tool-start" && value["itemId"] == "work")
    });
}

#[test]
fn supervised_project_steers_live_and_routes_the_escape_to_the_card() {
    let temp = Temp::new();
    let handle = start(&temp, "project-steer", Access::Project);
    await_tool(&handle);
    steer_twice(&handle);
    let Event::Trace { value, .. } = await_event(&handle, |event| {
        matches!(event,
        Event::Trace { value, .. } if value["kind"] == "question")
    }) else {
        unreachable!()
    };
    assert_eq!(value["questions"][0]["header"], "Approval needed");
    assert!(
        value["questions"][0]["question"]
            .as_str()
            .unwrap()
            .contains("synthetic outside project")
    );
    let reply = handle
        .send_checked(Action::Answer {
            run: "run".into(),
            item: value["itemId"].as_str().unwrap().into(),
            answers: BTreeMap::from([("decision".into(), vec!["Allow once".into()])]),
        })
        .ok()
        .unwrap();
    assert!(reply.recv_timeout(Duration::from_secs(2)).unwrap());
    assert_blue_reply(&handle, Access::Project);
    assert!(!temp.0.join("exec-called").exists());
}

#[test]
fn a_direction_the_turn_refuses_is_answered_as_not_taken() {
    let temp = Temp::new();
    let handle = start(&temp, "refuse-steer", Access::Project);
    await_tool(&handle);
    let receipt = handle
        .send_checked(Action::Steer {
            run: "run".into(),
            prompt: "Make it blue".into(),
            images: vec![],
        })
        .ok()
        .unwrap();
    assert!(!receipt.recv_timeout(Duration::from_secs(2)).unwrap());
    assert!(matches!(completed(&handle), RunResult::Success { .. }));
}

#[test]
fn full_access_steers_live() {
    let temp = Temp::new();
    let handle = start(&temp, "full-steer", Access::Computer);
    await_tool(&handle);
    steer_twice(&handle);
    assert_blue_reply(&handle, Access::Computer);
    assert!(!temp.0.join("exec-called").exists());
}

#[test]
fn crash_after_initialization_is_reported_without_cli_fallback() {
    let temp = Temp::new();
    let handle = start(&temp, "crash", Access::Project);
    await_tool(&handle);
    let RunResult::Failure {
        error, cancelled, ..
    } = completed(&handle)
    else {
        panic!("Expected a clean failure after the worker dies");
    };
    assert!(!cancelled);
    assert!(error.contains("Agent runtime"), "{error}");
    assert!(!temp.0.join("exec-called").exists());
}

#[test]
fn startup_failure_queues_directions_for_the_next_turn_of_the_same_run() {
    let temp = Temp::new();
    let handle = start(&temp, "startup-failure", Access::Project);
    steer_twice(&handle);
    fs::write(temp.0.join("startup-release"), "").unwrap();
    assert_blue_reply(&handle, Access::Project);
    assert!(temp.0.join("exec-called").exists());
}

#[test]
fn the_cli_fallback_reads_its_prompt_and_the_persons_servers_outside_its_arguments() {
    let temp = Temp::new();
    let home = temp.0.join("person");
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::write(
        home.join(".codex/config.toml"),
        "[mcp_servers.local]\ncommand='fixture-only-never-execute'\nenv={API_KEY='fixture-secret-key'}\n\
         [mcp_servers.remote]\nurl='https://example.test/mcp'\nhttp_headers={Authorization='Bearer fixture-secret-token'}\n",
    )
    .unwrap();
    let handle = start_with(&temp, "startup-failure", Access::Project, Some(&home));
    fs::write(temp.0.join("startup-release"), "").unwrap();
    assert!(matches!(completed(&handle), RunResult::Success { .. }));
    let argv = fs::read_to_string(temp.0.join("exec-argv.json")).unwrap();
    for private in [
        "fixture-secret-key",
        "fixture-secret-token",
        "Keep the original brief",
        "USER REQUEST",
    ] {
        assert!(!argv.contains(private), "{private}: {argv}");
    }
    // Powermove's own server is still named in the arguments.
    assert!(argv.contains("mcp_servers.powermove.command="), "{argv}");
    // Codex found the person's servers in its own configuration file.
    let seen: toml_edit::DocumentMut = fs::read_to_string(temp.0.join("exec-config.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let servers = &seen["mcp_servers"];
    assert_eq!(
        servers["local"]["env"]["API_KEY"].as_str(),
        Some("fixture-secret-key")
    );
    assert_eq!(
        servers["remote"]["http_headers"]["Authorization"].as_str(),
        Some("Bearer fixture-secret-token")
    );
    assert_eq!(servers["local"]["required"].as_bool(), Some(false));
    // Only the user can read that file, and the servers leave it with the turn.
    let config = temp.0.join("profile/codex-runtime/config.toml");
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(handle);
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(&config).unwrap().contains("mcp_servers") {
        assert!(Instant::now() < deadline, "servers stayed in Codex's file");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn fallback_forwards_stop_while_the_panel_is_behind() {
    let temp = Temp::new();
    let handle = start(&temp, "fallback-burst", Access::Project);
    fs::write(temp.0.join("startup-release"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !temp.0.join("burst-sent").exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    // Give the bridge a chance to fill its outer mailbox.
    thread::sleep(Duration::from_millis(100));
    let reply = handle
        .send_checked(Action::Cancel("run".into()))
        .ok()
        .unwrap();
    assert!(reply.recv_timeout(Duration::from_secs(2)).unwrap());
    assert!(matches!(
        completed(&handle),
        RunResult::Failure {
            cancelled: true,
            ..
        }
    ));
}
