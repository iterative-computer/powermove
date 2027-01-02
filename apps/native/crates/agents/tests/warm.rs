mod support;
use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    launch::{self, Environment, LaunchContext, Request, Resume},
    transport::{self, Handle},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};
use support::Temp;

fn fixture(dir: &Temp, provider: Provider) -> (Environment, Request) {
    let fake = dir.0.join("fixture");
    fs::write(&fake, include_str!("fakes/warm.py")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut env = Environment {
        profile: dir.0.join("profile"),
        ..Default::default()
    };
    for key in ["CODEX_BINARY", "CLAUDE_BINARY"] {
        env.vars.insert(key.into(), fake.display().to_string());
    }
    env.vars.insert("PM_AGENT_FAKE_SANDBOX".into(), "1".into());
    let request = Request {
        run: "run-1".into(),
        prompt: "first".into(),
        provider,
        model: Some("fixture".into()),
        effort: None,
        access: Access::Project,
        approval: ApprovalMode::Supervised,
        computer_consent: false,
        workspace: dir.0.join("workspace"),
        images: vec![],
        role: None,
        files: vec![],
        project: Some("p".into()),
    };
    (env, request)
}

fn start(env: &Environment, req: &Request, follow: bool) -> Handle {
    launch::launch_prepared(
        env,
        req.clone(),
        follow.then(|| Resume {
            session: "fixture-thread".into(),
            prompt: "follow".into(),
            sign_in: String::new(),
        }),
        LaunchContext {
            keep_process: true,
            ..Default::default()
        },
    )
    .unwrap()
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(6);
    while !ready() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
}
fn reserve(req: &Request) -> transport::warm::Ticket {
    let mut ticket = None;
    wait_for(|| {
        ticket = transport::warm::reserve(&req.workspace);
        ticket.is_some()
    });
    ticket.unwrap()
}

#[test]
fn deleting_the_thread_before_preparation_starts_cancels_it() {
    let dir = Temp::new();
    let (env, req) = fixture(&dir, Provider::Chatgpt);
    let ticket = reserve(&req);
    transport::warm::forget(&req.workspace);
    launch::prewarm(&env, req.clone(), None, ticket).unwrap();
    assert!(!req.workspace.exists());
}

fn done(h: Handle) {
    let mut completed = false;
    wait_for(|| match h.try_event() {
        Ok(Event::Completed { result, .. }) => {
            assert!(matches!(result, RunResult::Success { .. }), "{result:?}");
            completed = true;
            false
        }
        Ok(Event::Stopped(_)) => true,
        _ => false,
    });
    assert!(completed);
}

#[test]
fn changing_sign_in_after_preparation_starts_a_new_process_and_thread() {
    let dir = Temp::new();
    let (env, req) = fixture(&dir, Provider::Chatgpt);
    let saved = Resume {
        session: "fixture-thread".into(),
        prompt: String::new(),
        sign_in: String::new(),
    };
    launch::prewarm(&env, req.clone(), Some(saved), reserve(&req)).unwrap();
    let log = req.workspace.join("log");
    let prepared = fs::read_to_string(&log).unwrap();
    let pid = prepared.strip_suffix(" resume\n").unwrap();

    pm_agents::workspace::sign_in_changed(&env.profile, Provider::Chatgpt);
    done(start(&env, &req, true));
    let records = fs::read_to_string(log).unwrap();
    let sent = records.strip_prefix(&prepared).unwrap();
    let fresh = sent.split_whitespace().next().unwrap();
    assert_ne!(pid, fresh);
    assert_eq!(sent, format!("{fresh} start\n{fresh} first\n"));
    transport::warm::forget(&req.workspace);
}

#[test]
fn preparing_sends_no_prompt_and_each_provider_reuses_only_a_matching_session() {
    for provider in [Provider::Chatgpt, Provider::Claude] {
        let dir = Temp::new();
        let (env, mut req) = fixture(&dir, provider);
        // A name of its own: the other tests' runs are live beside it.
        req.run = "prepared".into();
        let log = || fs::read_to_string(req.workspace.join("log")).unwrap_or_default();
        launch::prewarm(&env, req.clone(), None, reserve(&req)).unwrap();
        wait_for(|| !log().is_empty());
        let pid = log().split_whitespace().next().unwrap().to_owned();
        assert_eq!(log(), format!("{pid} start\n"));
        assert!(!launch::grants::run_live(&req.run));
        let key = fs::read_to_string(req.workspace.join("key")).unwrap();
        let socket = transport::AgentConnection::claim(&key).unwrap();
        assert!(transport::AgentConnection::claim(&key).is_none());
        done(start(&env, &req, false));
        req.run = "run-2".into();
        done(start(&env, &req, true));
        assert_eq!(log(), format!("{pid} start\n{pid} first\n{pid} follow\n"));
        assert_eq!(socket.admit(|| true), None);
        req.approval = ApprovalMode::Auto;
        req.run = "run-3".into();
        fs::write(req.workspace.join("hold"), "").unwrap();
        let handle = start(&env, &req, true);
        wait_for(|| log().lines().count() == 5);
        let key = fs::read_to_string(req.workspace.join("key")).unwrap();
        let _second = transport::AgentConnection::claim(&key).unwrap();
        fs::remove_file(req.workspace.join("hold")).unwrap();
        done(handle);
        let records = log();
        assert_eq!(records.lines().count(), 5, "{records}");
        assert!(
            records.lines().nth(3).unwrap().ends_with(" resume"),
            "{records}"
        );
        pm_agents::workspace::sign_in_changed(&env.profile, provider);
        req.run = "run-4".into();
        done(start(&env, &req, true));
        assert!(log().lines().nth(5).unwrap().ends_with(" start"));
        assert!(log().lines().last().unwrap().ends_with(" first"));
        transport::warm::forget(&req.workspace);
    }
}

#[test]
fn stop_unbinds_the_socket_before_the_provider_answers_and_a_crash_resumes_cold() {
    for provider in [Provider::Chatgpt, Provider::Claude] {
        let dir = Temp::new();
        let (env, mut req) = fixture(&dir, provider);
        req.run = "cancel".into();
        launch::prewarm(&env, req.clone(), None, reserve(&req)).unwrap();
        let log = || fs::read_to_string(req.workspace.join("log")).unwrap_or_default();
        wait_for(|| !log().is_empty());
        let read_key = || fs::read_to_string(req.workspace.join("key")).unwrap();
        let socket = transport::AgentConnection::claim(&read_key()).unwrap();
        fs::write(req.workspace.join("hold"), "").unwrap();
        let handle = start(&env, &req, false);
        wait_for(|| log().lines().count() == 2);
        let token = socket.admit(|| true).unwrap();
        assert_eq!(launch::grants::resolve(&token).unwrap().0, req.run);
        let reply = handle
            .send_checked(transport::Action::Cancel(req.run.clone()))
            .ok()
            .unwrap();
        assert!(reply.recv_timeout(Duration::from_secs(3)).unwrap());
        assert_eq!(socket.admit(|| true), None);
        drop(handle);
        assert!(!launch::grants::run_live(&req.run));
        fs::remove_file(req.workspace.join("hold")).unwrap();

        req.run = "before-crash".into();
        launch::prewarm(&env, req.clone(), None, reserve(&req)).unwrap();
        wait_for(|| log().lines().count() == 3);
        let connection = transport::AgentConnection::claim(&read_key()).unwrap();
        done(start(&env, &req, false));
        // Simulate the tool server dying between messages.
        drop(connection);
        req.run = "after-crash".into();
        done(start(&env, &req, true));
        assert!(log().lines().nth(4).unwrap().ends_with(" resume"));
        assert!(log().lines().last().unwrap().ends_with(" follow"));
        transport::warm::forget(&req.workspace);
    }
}
