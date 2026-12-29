use pm_agents::{
    Access, Event, Provider, RunResult, aero,
    edge::{Chunk, Net, NetRequest},
    inference::{PowermoveAccount, Session},
    launch::{self, Environment, Request},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

const FIRST: &str = "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello \"},\"finish_reason\":null}]}\n\n";
const LAST: &str = "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"again.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

#[derive(Debug)]
struct Account;
impl PowermoveAccount for Account {
    fn session(&self) -> Option<Session> {
        Some(Session {
            origin: "https://cloud.test".into(),
            token: "test-only".into(),
        })
    }
}

struct Project(u32);
impl aero::Session for Project {
    fn context(&mut self) -> Result<Value, String> {
        Ok(json!({"revision":self.0}))
    }
    fn call(
        &mut self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(&str) -> bool,
    ) -> Result<aero::ToolResult, String> {
        panic!("no tool should run")
    }
    fn failures(&mut self) -> Vec<aero::Failure> {
        vec![]
    }
    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug)]
struct Seen {
    method: String,
    id: String,
    frame: String,
    body: String,
}
#[derive(Debug, Default)]
struct Proxy {
    replies: Mutex<VecDeque<(u16, String)>>,
    seen: Mutex<Vec<Seen>>,
}
impl Net for Proxy {
    fn stream(
        &self,
        request: &NetRequest<'_>,
        _: &AtomicBool,
        on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        let header = |key: &str| {
            request
                .headers
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        self.seen.lock().unwrap().push(Seen {
            method: request.method.into(),
            id: header("x-powermove-request-id"),
            frame: header("x-powermove-frame"),
            body: String::from_utf8(request.body.to_vec()).unwrap(),
        });
        let (status, data) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected retry");
        if status == 0 {
            return Err("The model stopped responding".into());
        }
        on(Chunk::Status(status))?;
        for part in data.as_bytes().chunks(13) {
            on(Chunk::Data(part))?;
        }
        Ok(())
    }
}

fn run(proxy: &Arc<Proxy>, path: &PathBuf, revision: u32, run: &str) -> Result<String, String> {
    asked(proxy, path, revision, run, "Continue the edit")
}

fn asked(
    proxy: &Arc<Proxy>,
    path: &PathBuf,
    revision: u32,
    run: &str,
    prompt: &str,
) -> Result<String, String> {
    let mut env = Environment::current(path.clone(), vec![], vec![]);
    env.powermove = Some(Arc::new(Account));
    env.net = Some(proxy.clone());
    env.aero = Some(aero::Launcher(Arc::new(move |_, _, _| {
        Ok(Box::new(Project(revision)))
    })));
    let handle = launch::launch(
        &env,
        Request {
            run: run.into(),
            prompt: prompt.into(),
            provider: Provider::Aero,
            model: Some("pm/anthropic/claude-opus-5-5".into()),
            effort: Some("high".into()),
            access: Access::Project,
            approval: Default::default(),
            computer_consent: false,
            workspace: path.clone(),
            images: vec![],
            role: None,
            files: vec![],
            project: Some("test".into()),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match handle.try_event() {
            Ok(Event::Completed { result, .. }) => {
                return match result {
                    RunResult::Failure { error, .. } => Err(error),
                    RunResult::Success { text, .. } => Ok(text),
                };
            }
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(_) => panic!("worker exited"),
        }
    }
    panic!("run timed out")
}

#[test]
fn a_timeout_503_and_partial_stream_recover_once_without_replaying_a_delta() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-resume-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    proxy.replies.lock().unwrap().extend([
        (0, String::new()),
        (503, "{}".into()),
        (200, format!(": keepalive\n\n{FIRST}data: {{\"id\":")),
        (200, LAST.into()),
    ]);
    assert_eq!(run(&proxy, &root, 1, "resume").unwrap(), "Hello again.");
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(
        seen.iter().map(|s| s.method.as_str()).collect::<Vec<_>>(),
        ["POST", "POST", "POST", "GET"]
    );
    assert!(
        seen.iter()
            .all(|s| s.id.starts_with("aero-") && s.id == seen[0].id)
    );
    assert!(seen[..3].iter().all(|s| s.body == seen[0].body));
    assert_eq!(seen[3].frame, "2");
    assert!(seen[3].body.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_reply_that_started_survives_a_connection_gone_for_a_few_seconds() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-outage-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    proxy.replies.lock().unwrap().extend([
        (200, FIRST.into()),
        (0, String::new()),
        (0, String::new()),
        (0, String::new()),
        (200, LAST.into()),
    ]);
    assert_eq!(run(&proxy, &root, 1, "outage").unwrap(), "Hello again.");
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(seen.len(), 5);
    assert!(seen[1..].iter().all(|s| s.method == "GET" && s.id == seen[0].id && s.frame == "1"));
    drop(seen);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_uncertain_provider_failure_keeps_the_request_id_and_project_delta_for_resend() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-resend-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    proxy.replies.lock().unwrap().extend([
        (200, format!("{FIRST}{LAST}")),
        (
            200,
            "data: {\"error\":{\"code\":\"provider_unavailable\",\"message\":\"test-only\"}}\n\n"
                .into(),
        ),
        (200, format!("{FIRST}{LAST}")),
    ]);
    run(&proxy, &root, 1, "initial").unwrap();
    let failure = run(&proxy, &root, 2, "failed").unwrap_err();
    assert!(
        failure.contains("unavailable") && !failure.contains("test-only"),
        "{failure}"
    );
    run(&proxy, &root, 2, "resend").unwrap();
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(failure.contains(&seen[1].id));
    assert_ne!(seen[1].id, seen[2].id);
    for request in &seen[1..] {
        assert!(
            request.body.contains("Project updates") && request.body.contains("Continue the edit")
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_definitive_replay_refusal_retries_the_same_prompt_without_stale_reasoning() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-repair-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    let thinking = json!({"id":"c","choices":[{"index":0,"delta":{"reasoning_content":"Think","reasoning_details":[{"type":"reasoning.aero","provider":"anthropic","text":"Think","metadata":{"signature":"prior-signature"}}]},"finish_reason":null}]});
    proxy.replies.lock().unwrap().extend([
        (200, format!("data: {thinking}\n\n{FIRST}{LAST}")),
        (
            200,
            "data: {\"error\":{\"code\":\"provider_history\"}}\n\n".into(),
        ),
        (200, format!("{FIRST}{LAST}")),
    ]);
    run(&proxy, &root, 1, "initial").unwrap();
    assert_eq!(run(&proxy, &root, 2, "followup").unwrap(), "Hello again.");
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen[1].body.contains("prior-signature"));
    assert!(!seen[2].body.contains("prior-signature"));
    assert!(seen[2].body.contains("Project updates") && seen[2].body.contains("Continue the edit"));
    assert_ne!(seen[1].id, seen[2].id);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_context_refusal_inside_a_200_is_returned_to_fx_for_compaction() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-context-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    proxy.replies.lock().unwrap().extend([
        (200, format!("{FIRST}{LAST}")),
        (
            200,
            "data: {\"error\":{\"code\":\"provider_context\"}}\n\n".into(),
        ),
        (200, format!("{FIRST}{LAST}")),
    ]);
    asked(
        &proxy,
        &root,
        1,
        "initial",
        &"Review footage. ".repeat(5000),
    )
    .unwrap();
    assert_eq!(
        run(&proxy, &root, 2, "after-context").unwrap(),
        "Hello again."
    );
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen[2].body.contains("<compacted_conversation>"));
    assert!(seen[2].body.contains("Continue the edit"));
    assert!(seen[2].body.len() < seen[1].body.len());
    assert!(seen.windows(2).all(|pair| pair[0].id != pair[1].id));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_proven_unsent_admission_can_retry_and_a_busy_resume_keeps_the_cursor() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-admission-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    proxy.replies.lock().unwrap().extend([
        (503, r#"{"error":{"code":"admission_timeout"}}"#.into()),
        (200, FIRST.into()),
        (
            429,
            r#"{"error":{"code":"rate_limited","retryAfter":1}}"#.into(),
        ),
        (200, LAST.into()),
    ]);
    assert_eq!(run(&proxy, &root, 1, "admit").unwrap(), "Hello again.");
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert_ne!(seen[0].id, seen[1].id);
    for request in &seen[2..] {
        assert_eq!(request.id, seen[1].id);
        assert_eq!(request.method, "GET");
        assert_eq!(request.frame, "1");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// Subagent 3, round five: a run launched again with new words (a direction
/// that restarted its turn, a continuation after its tasks, a task's next
/// turn) ran the prompt it stored the first time, so the new words never
/// reached the model. Each request a run is launched with is its own input.
#[test]
fn a_run_launched_again_with_new_words_is_asked_them() {
    if !pm_aero_core::available() {
        return;
    }
    let root = std::env::temp_dir().join(format!("aero-again-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let proxy = Arc::new(Proxy::default());
    proxy.replies.lock().unwrap().extend([
        (200, format!("{FIRST}{LAST}")),
        (200, format!("{FIRST}{LAST}")),
    ]);
    asked(&proxy, &root, 1, "same", "Make it red").unwrap();
    asked(&proxy, &root, 1, "same", "Now make it blue").unwrap();
    let seen = proxy.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[1].body.contains("Now make it blue"),
        "{}",
        seen[1].body
    );
    std::fs::remove_dir_all(root).unwrap();
}
