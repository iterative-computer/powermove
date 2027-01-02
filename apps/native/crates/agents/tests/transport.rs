mod support;
use pm_agents::{
    Access, ApprovalMode, Event, RunResult,
    approvals::Authority,
    claude, codex,
    transport::{self, Action, Machine, ProcessSpec},
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc::{RecvTimeoutError, TryRecvError, TrySendError},
    thread,
    time::{Duration, Instant},
};
use support::Temp;
fn spec(t: &Temp, name: &str) -> ProcessSpec {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    ProcessSpec {
        executable: "/usr/bin/python3".into(),
        args: vec![
            base.join("fixtures/fake-runtime.py")
                .to_str()
                .unwrap()
                .into(),
            base.join(format!("fixtures/{name}.json"))
                .to_str()
                .unwrap()
                .into(),
        ],
        cwd: t.0.clone(),
        env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
    }
}
fn run() -> codex::Run {
    serde_json::from_value(json!({"id":"oracle-run","cwd":"/workspace/agent","prompt":"Make a progressive blur effect","schema":{"type":"object"},"model":"gpt-6.1-sol","reasoningEffort":"ultra","imagePaths":[],"config":{"mcp_servers":{}},"resumeThread":null})).unwrap()
}
fn replay(name: &str) {
    let t = Temp::new();
    let h = transport::spawn(
        spec(&t, name),
        if name.starts_with("codex") {
            Machine::Codex(codex::Client::default())
        } else {
            Machine::Claude(claude::Client::new(
                "oracle-run".into(),
                Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                0,
            ))
        },
        vec![],
    );
    if name.starts_with("codex") {
        h.send(Action::Run(Box::new(run()))).ok().unwrap();
    }
    let end = Instant::now() + Duration::from_secs(5);
    let mut result = None;
    let mut stopped = false;
    let mut steered = false;
    while Instant::now() < end {
        match h.try_event() {
            Ok(Event::Session { .. }) if name == "codex-steer" && !steered => {
                steered = true;
                h.send(Action::Steer {
                    run: "oracle-run".into(),
                    prompt: "Make the edge softer".into(),
                    images: vec![],
                })
                .ok()
                .unwrap();
            }
            Ok(Event::Trace { value, .. }) if value["kind"] == "question" => {
                let (item, answers) = if name == "codex-question" {
                    (
                        "q1",
                        BTreeMap::from([("style".into(), vec!["Soft".into()])]),
                    )
                } else if name == "claude-control" {
                    (
                        "ask-1",
                        BTreeMap::from([("ask-1-0".into(), vec!["Blue".into(), "Green".into()])]),
                    )
                } else {
                    continue;
                };
                h.send(Action::Answer {
                    run: "oracle-run".into(),
                    item: item.into(),
                    answers,
                })
                .ok()
                .unwrap();
            }
            Ok(Event::Completed { result: r, .. }) => result = Some(r),
            Ok(Event::Stopped(_)) => {
                stopped = true;
                break;
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
            Err(TryRecvError::Disconnected) => break,
        }
    }
    assert!(stopped, "{name}: worker did not stop");
    assert!(
        matches!(result, Some(RunResult::Success { .. })),
        "{name}: {result:?}"
    );
}
#[test]
fn app_server_real_pipes_match_ts_transcript() {
    replay("codex-happy");
}
#[test]
fn app_server_held_question_roundtrip_over_real_pipes() {
    replay("codex-question");
}
#[test]
fn app_server_steering_roundtrip_over_real_pipes() {
    replay("codex-steer");
}
#[test]
fn claude_shipped_stream_over_real_pipes() {
    replay("claude-stream");
}
#[test]
fn spawn_failure_is_reported_without_blocking_caller() {
    let t = Temp::new();
    let start = Instant::now();
    let mut s = spec(&t, "claude-stream");
    s.executable = t.0.join("missing");
    let h = transport::spawn(
        s,
        Machine::Claude(claude::Client::new(
            "r".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    let end = Instant::now() + Duration::from_secs(2);
    let mut failed = false;
    while Instant::now() < end {
        if let Ok(Event::Completed {
            result: RunResult::Failure { .. },
            ..
        }) = h.try_event()
        {
            failed = true;
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(failed);
}
#[test]
fn stalled_stdin_cannot_prevent_cancellation() {
    let t = Temp::new();
    let s = ProcessSpec {
        executable: "/usr/bin/python3".into(),
        args: vec!["-c".into(), "import time; time.sleep(30)".into()],
        cwd: t.0.clone(),
        env: BTreeMap::new(),
    };
    let h = transport::spawn(
        s,
        Machine::Claude(claude::Client::new(
            "r".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![json!({"large":"x".repeat(1024*1024)})],
    );
    h.send(Action::Cancel("r".into())).ok().unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let mut cancelled = false;
    let mut stopped = false;
    while Instant::now() < end {
        match h.try_event() {
            Ok(Event::Completed {
                result:
                    RunResult::Failure {
                        cancelled: true, ..
                    },
                ..
            }) => cancelled = true,
            Ok(Event::Stopped(_)) => {
                stopped = true;
                break;
            }
            _ => thread::sleep(Duration::from_millis(2)),
        }
    }
    assert!(cancelled && stopped);
}

#[test]
fn checked_delivery_distinguishes_mailbox_admission_from_held_question_acceptance() {
    let t = Temp::new();
    let handle = transport::spawn(
        spec(&t, "claude-control"),
        Machine::Claude(claude::Client::new(
            "oracle-run".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(handle.try_event(), Ok(Event::Trace {value,..}) if value["kind"] == "question")
        {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    let missing = handle
        .send_checked(Action::Answer {
            run: "oracle-run".into(),
            item: "withdrawn".into(),
            answers: BTreeMap::new(),
        })
        .ok()
        .unwrap();
    assert!(!missing.recv_timeout(Duration::from_secs(2)).unwrap());
    let answer = Action::Answer {
        run: "oracle-run".into(),
        item: "ask-1".into(),
        answers: BTreeMap::from([("ask-1-0".into(), vec!["Blue".into(), "Green".into()])]),
    };
    let accepted = handle.send_checked(answer).ok().unwrap();
    assert!(accepted.recv_timeout(Duration::from_secs(2)).unwrap());
    // The run goes on with the answer, and may have ended by now.
    match handle.send_checked(Action::Answer {
        run: "oracle-run".into(),
        item: "ask-1".into(),
        answers: BTreeMap::new(),
    }) {
        Ok(repeated) => match repeated.recv_timeout(Duration::from_secs(2)) {
            Ok(accepted) => assert!(!accepted),
            Err(error) => assert_eq!(error, RecvTimeoutError::Disconnected),
        },
        Err(error) => assert!(matches!(error, TrySendError::Disconnected(_))),
    }
}

#[test]
fn process_drain_delivers_lifecycle_and_provider_events() {
    let temp = Temp::new();
    let handle = transport::spawn(
        spec(&temp, "codex-happy"),
        Machine::Codex(codex::Client::default()),
        vec![],
    );
    handle.send(Action::Run(Box::new(run()))).ok().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut ready, mut session, mut stopped, mut completed, mut traces) =
        (false, false, false, 0, 0);
    while Instant::now() < deadline {
        match handle.try_event() {
            Ok(Event::Ready) => ready = true,
            Ok(Event::Session { .. }) => session = true,
            Ok(Event::Stopped(_)) => {
                stopped = true;
                break;
            }
            Ok(Event::Completed {
                result: RunResult::Success { .. },
                ..
            }) => completed += 1,
            Ok(Event::Trace { .. }) => traces += 1,
            Ok(Event::Progress { .. }) => {}
            Ok(other) => panic!("unexpected event {other:?}"),
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
            Err(TryRecvError::Disconnected) => break,
        }
    }
    assert!(ready && session && stopped);
    assert_eq!(completed, 1);
    assert!(traces > 0);
}

#[test]
fn codex_exec_receives_eof_before_starting_work() {
    let t = Temp::new();
    let h = transport::spawn(
        ProcessSpec {
            executable: "/usr/bin/python3".into(),
            args: vec!["-c".into(), "import sys,pathlib,time; assert sys.stdin.read() == ''; time.sleep(2.2); pathlib.Path('stdin-closed').write_text('yes')".into()],
            cwd: t.0.clone(),
            env: BTreeMap::new(),
        },
        Machine::CodexExec {
            client: pm_agents::codex_exec::Client::new(
                "r".into(),
                Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                0,
            ),
            output: t.0.join("reply.json"),
        },
        vec![],
    );
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !t.0.join("stdin-closed").exists() {
        thread::sleep(Duration::from_millis(5));
    }
    let closed = t.0.join("stdin-closed").exists();
    drop(h);
    assert!(
        closed,
        "codex exec waits for EOF before resolving its prompt"
    );
}

/// A subscriber held up by a slow save (more than the 256-event mailbox behind)
/// pauses the runtime through its stdout pipe; the turn completes with every
/// streamed delta in order instead of ending as "not draining events".
#[test]
fn a_slow_subscriber_pauses_the_runtime_instead_of_ending_the_turn() {
    replay_paused_stream(Duration::from_millis(300));
}

#[test]
#[ignore = "real-time regression for the former one-minute delivery timeout"]
fn a_backgrounded_panel_can_resume_after_more_than_a_minute() {
    replay_paused_stream(Duration::from_secs(65));
}

fn replay_paused_stream(pause: Duration) {
    let t = Temp::new();
    let script = r#"
import json, sys
sid = "11111111-1111-4111-8111-111111111111"
def emit(v):
    sys.stdout.write(json.dumps(v) + "\n")
emit({"type": "system", "subtype": "init", "session_id": sid})
emit({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "m"}}, "session_id": sid})
for n in range(2000):
    emit({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "%d " % n}}, "session_id": sid})
emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}, "session_id": sid})
emit({"type": "stream_event", "event": {"type": "message_stop"}, "session_id": sid})
emit({"type": "result", "subtype": "success", "is_error": False, "result": "done", "session_id": sid})
sys.stdout.flush()
"#;
    let h = transport::spawn(
        ProcessSpec {
            executable: "/usr/bin/python3".into(),
            args: vec!["-c".into(), script.into()],
            cwd: t.0.clone(),
            env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        },
        Machine::Claude(claude::Client::new(
            "oracle-run".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    // The subscriber is busy (a kernel save) while the runtime streams.
    thread::sleep(pause);
    let end = Instant::now() + Duration::from_secs(10);
    let mut deltas = 0;
    let mut result = None;
    while Instant::now() < end {
        match h.try_event() {
            Ok(Event::Trace { value, .. }) if value["kind"] == "answer" => {
                assert_eq!(value["text"], format!("{deltas} "));
                deltas += 1;
            }
            Ok(Event::Completed { result: r, .. }) => result = Some(r),
            Ok(Event::Stopped(reason)) => {
                assert!(!reason.contains("not draining"), "{reason}");
                break;
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(1)),
            Err(TryRecvError::Disconnected) => break,
        }
    }
    assert_eq!(deltas, 2000);
    assert!(
        matches!(result, Some(RunResult::Success { .. })),
        "{result:?}"
    );
}

#[test]
fn a_full_mailbox_preserves_the_codex_exec_exit_result() {
    let t = Temp::new();
    let mut process = spec(&t, "unused");
    process.args = vec![
        "-c".into(),
        r#"import pathlib
for i in range(256):
    print('{"type":"item.started","item":{"type":"web_search"}}')
pathlib.Path('reply.json').write_text('done')"#
            .into(),
    ];
    let handle = transport::spawn(
        process,
        Machine::CodexExec {
            client: pm_agents::codex_exec::Client::new(
                "r".into(),
                Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                0,
            ),
            output: t.0.join("reply.json"),
        },
        vec![],
    );
    thread::sleep(Duration::from_millis(300));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut results = vec![];
    loop {
        assert!(Instant::now() < deadline);
        match handle.try_event() {
            Ok(Event::Completed { result, .. }) => results.push(result),
            Ok(Event::Stopped(_)) => break,
            Ok(_) => {}
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(1)),
            Err(TryRecvError::Disconnected) => panic!("missing stop"),
        }
    }
    assert_eq!(
        results,
        [RunResult::success("done".into(), Access::Project)]
    );
}

#[test]
fn cancellation_is_acknowledged_before_a_full_mailbox_drains() {
    let t = Temp::new();
    let mut process = spec(&t, "unused");
    process.args = vec!["-c".into(), "import sys; sys.stdin.read()".into()];
    let handle = transport::spawn(
        process,
        Machine::Claude(claude::Client::new(
            "r".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    // Each rejected run emits a warning. Receipts let us fill the mailbox
    // exactly, without relying on how quickly a subprocess writes to stdout.
    for _ in 0..2 {
        let replies: Vec<_> = (0..128)
            .map(|_| {
                handle
                    .send_checked(Action::Run(Box::new(run())))
                    .ok()
                    .unwrap()
            })
            .collect();
        for reply in replies {
            assert!(!reply.recv_timeout(Duration::from_secs(2)).unwrap());
        }
    }
    let reply = handle
        .send_checked(Action::Cancel("r".into()))
        .ok()
        .unwrap();
    assert!(reply.recv_timeout(Duration::from_secs(2)).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut warnings = 0;
    loop {
        assert!(Instant::now() < deadline);
        match handle.try_event() {
            Ok(Event::Warning(_)) => warnings += 1,
            Ok(Event::Completed {
                result:
                    RunResult::Failure {
                        cancelled: true, ..
                    },
                ..
            }) => break,
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(1)),
            other => panic!("expected cancellation, got {other:?}"),
        }
    }
    assert_eq!(warnings, 256);
}
