use pm_agents::{
    Access, ApprovalMode, Event, RunResult,
    approvals::Authority,
    claude, codex,
    context::Told,
    delivery::Surface,
    history::Receipt,
    persistence::Store,
    transport::{self, Machine, ProcessSpec},
};
use pm_panel_agentpanel::{
    Error,
    model::{CHECKPOINT_MS, Effect, EffectKind, Panel},
    runtime::{ProviderRuns, SettledDirections},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
#[derive(Default)]
struct Memory {
    data: BTreeMap<String, Value>,
    fail: bool,
    writes: usize,
}
impl Store for Memory {
    fn get(&mut self, key: &str) -> io::Result<Option<Value>> {
        Ok(self.data.get(key).cloned())
    }
    fn set(&mut self, key: &str, value: &Value) -> io::Result<()> {
        if self.fail {
            return Err(io::Error::other("injected storage failure"));
        }
        self.data.insert(key.into(), value.clone());
        self.writes += 1;
        Ok(())
    }
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "pm-panel-worker-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn setup() -> (Memory, Panel, Effect) {
    let mut store = Memory::default();
    let mut panel = Panel::load(&mut store, "p", "t", 0).unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Original brief", 1, false);
    let effect = panel.submit("t", "run", "request", 10).unwrap();
    (store, panel, effect)
}
fn spec(temp: &Temp, mode: &str) -> ProcessSpec {
    ProcessSpec {
        executable: "python3".into(),
        args: vec![
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/provider-worker.py")
                .to_str()
                .unwrap()
                .into(),
            mode.into(),
            temp.0.join("interrupt").to_str().unwrap().into(),
        ],
        cwd: temp.0.clone(),
        env: BTreeMap::from([("PATH".into(), std::env::var("PATH").unwrap())]),
    }
}
fn peer(temp: &Temp, mode: &str) -> transport::Handle {
    transport::spawn(
        spec(temp, mode),
        Machine::Claude(claude::Client::new(
            "run".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    )
}
fn drain(
    runs: &mut ProviderRuns,
    panel: &mut Panel,
    store: &mut impl Store,
    until: impl Fn(&Panel) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        runs.poll(panel, store, 100, 256).unwrap();
        if until(panel) {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("provider publication timed out");
}
#[test]
fn no_process_launch_before_durable_submission_and_retry_launches_once() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    store.fail = true;
    assert!(
        runs.start(&mut panel, &mut store, &effect, 10, || panic!(
            "must not launch"
        ))
        .is_err()
    );
    assert!(runs.is_empty());
    store.fail = false;
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude"))
    })
    .unwrap();
    assert_eq!(
        store.data["agentThreads.p"]["threads"][0]["lastRunStatus"],
        "running"
    );
    assert_eq!(
        runs.start(&mut panel, &mut store, &effect, 11, || panic!(
            "duplicate launch"
        )),
        Err(Error::Busy)
    );
}
#[test]
fn composer_dispatches_before_storage_and_retries_only_the_write() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    store.fail = true;
    let mut launches = 0;
    runs.start_admitted(&mut panel, &effect, 10, || {
        launches += 1;
        Ok(peer(&temp, "claude"))
    })
    .unwrap();
    assert_eq!(launches, 1);
    assert!(panel.unsaved());
    assert!(!store.data.contains_key("agentThreads.p"));
    assert!(panel.checkpoint(&mut store, 10 + CHECKPOINT_MS).is_err());
    assert_eq!(
        runs.start_admitted(&mut panel, &effect, 11, || panic!("duplicate launch")),
        Err(Error::Busy)
    );
    store.fail = false;
    assert!(panel.checkpoint(&mut store, 11 + CHECKPOINT_MS).unwrap());
    assert_eq!(
        store.data["agentThreads.p"]["threads"][0]["lastRunStatus"],
        "running"
    );
    assert_eq!(
        store.data["agentThreads.p"]["threads"][0]["conversation"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn real_pipe_question_answer_background_stream_and_reopen_preserve_receipts() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude"))
    })
    .unwrap();
    panel.new_thread("other", 12).unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().question("question").is_some()
    });
    panel
        .choose_answer("t", "question", "question-0", "Soft")
        .unwrap();
    let answer = panel.answer_at("t", "question", false, 0).unwrap();
    runs.dispatch(&mut panel, &mut store, &answer, 100).unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    let end = Instant::now() + Duration::from_secs(5);
    while !runs.is_empty() && Instant::now() < end {
        runs.poll(&mut panel, &mut store, 120, 256).unwrap();
        thread::sleep(Duration::from_millis(2));
    }
    assert!(runs.is_empty());
    assert_eq!(panel.active_id(), "other");
    // S114: the host hears the send, the question and the finished turn.
    let notices = runs.take_notices();
    assert_eq!(
        notices.first(),
        Some(&pm_panel_agentpanel::runtime::Notice::Sent { thread: "t".into() })
    );
    assert!(notices.iter().any(|n| matches!(
        n,
        pm_panel_agentpanel::runtime::Notice::Question { thread, .. } if thread == "t"
    )));
    assert!(notices.iter().any(|n| matches!(
        n,
        pm_panel_agentpanel::runtime::Notice::Finished { thread, stopped: false, .. } if thread == "t"
    )));
    assert!(runs.take_notices().is_empty());
    let archived = panel.raw_archive().clone();
    let receipts = archived["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "t")
        .unwrap()["nativeRunEvents"]
        .as_array()
        .unwrap();
    assert!(receipts.iter().any(|r| r["event"]["kind"] == "session"));
    assert!(receipts.iter().any(|r| r["event"]["kind"] == "completed"));
    assert!(receipts.iter().any(|r| r["event"]["kind"] == "stopped"));
    let reopened = Panel::load(&mut store, "p", "blank", 200).unwrap();
    assert_eq!(reopened.raw_archive(), &archived);
    assert!(reopened.session("t").unwrap().run.is_none());
    assert!(
        reopened
            .session("t")
            .unwrap()
            .conversation
            .values()
            .any(|m| m["steps"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v["text"] == "**Done**")))
    );
}
#[test]
fn failed_event_publication_keeps_exact_event_for_retry_before_later_delivery() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude"))
    })
    .unwrap();
    store.fail = true;
    let before = panel.raw_archive().clone();
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if runs.poll(&mut panel, &mut store, 20, 1).is_err() {
            break;
        }
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(panel.raw_archive(), &before);
    assert!(panel.session("t").unwrap().question("question").is_none());
    store.fail = false;
    assert_eq!(runs.poll(&mut panel, &mut store, 20, 1).unwrap(), 1);
    assert!(panel.session("t").unwrap().question("question").is_some());
    assert_eq!(
        panel.raw_archive()["threads"][0]["nativeRunEvents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
#[test]
fn receipt_conflicts_fail_atomically_and_startup_failure_becomes_durable_terminal() {
    let (mut store, mut panel, _) = setup();
    panel.save(&mut store, 10).unwrap();
    let mut receipt = Receipt {
        source: "run".into(),
        sequence: 0,
        event: Event::Ready,
    };
    assert!(panel.provider_event(&mut store, "t", &receipt, 11).unwrap());
    assert!(!panel.provider_event(&mut store, "t", &receipt, 11).unwrap());
    receipt.event = Event::Warning("different".into());
    let before = panel.raw_archive().clone();
    assert!(panel.provider_event(&mut store, "t", &receipt, 12).is_err());
    assert_eq!(panel.raw_archive(), &before);
    receipt.sequence = 1;
    receipt.event = Event::Stopped("Could not start agent runtime".into());
    panel.provider_event(&mut store, "t", &receipt, 13).unwrap();
    assert!(panel.session("t").unwrap().run.is_none());
    assert_eq!(panel.raw_archive()["threads"][0]["lastRunStatus"], "failed");
}
#[test]
fn restart_keeps_interrupted_trace_and_never_restores_computer_authority() {
    let (mut store, mut panel, _) = setup();
    let receipt = Receipt {
        source: "run".into(),
        sequence: 0,
        event: Event::Trace {
            run: "run".into(),
            value: json!({"kind":"answer","text":"Partial original"}),
        },
    };
    panel.provider_event(&mut store, "t", &receipt, 12).unwrap();
    assert!(!panel.checkpoint(&mut store, 11 + CHECKPOINT_MS).unwrap());
    assert!(panel.checkpoint(&mut store, 12 + CHECKPOINT_MS).unwrap());
    let reopened = Panel::load(&mut store, "p", "blank", 200).unwrap();
    assert!(reopened.session("t").unwrap().run.is_none());
    assert_eq!(
        reopened
            .session("t")
            .unwrap()
            .trace
            .rows
            .values()
            .next()
            .unwrap()["text"],
        "Partial original"
    );
    assert_ne!(
        reopened.session("t").unwrap().settings.access,
        Access::Computer
    );
}
#[test]
fn a_long_stream_checkpoints_instead_of_saving_every_fragment() {
    let (mut store, mut panel, _) = setup();
    panel.save(&mut store, 10).unwrap();
    let before = store.writes;
    // 2,000 tokens over four seconds, then the reply completes.
    for sequence in 0..2000u64 {
        let receipt = Receipt {
            source: "run".into(),
            sequence,
            event: Event::Trace {
                run: "run".into(),
                value: json!({"kind":"answer","text":"x"}),
            },
        };
        let now = 10 + sequence * 2;
        assert!(
            panel
                .provider_event(&mut store, "t", &receipt, now)
                .unwrap()
        );
        panel.checkpoint(&mut store, now).unwrap();
    }
    assert!(
        store.writes - before <= 4,
        "{} writes",
        store.writes - before
    );
    let receipt = Receipt {
        source: "run".into(),
        sequence: 2000,
        event: Event::Completed {
            run: "run".into(),
            result: RunResult::success("Done".into(), Access::Editor),
        },
    };
    panel
        .provider_event(&mut store, "t", &receipt, 4100)
        .unwrap();
    assert!(!panel.unsaved());
    let receipts = panel.raw_archive()["threads"][0]["nativeRunEvents"]
        .as_array()
        .unwrap();
    assert_eq!(receipts.len(), 1, "fragments keep no receipt");
    let reopened = Panel::load(&mut store, "p", "blank", 5000).unwrap();
    assert_eq!(reopened.raw_archive(), panel.raw_archive());
}
#[test]
fn effects_the_host_cannot_carry_out_settle_instead_of_stranding_the_thread() {
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    // A Stop for a run with no process: acknowledged as refused, Stop again usable.
    let stop = panel.stop("t").unwrap();
    let error = runs
        .dispatch(&mut panel, &mut store, &stop, 11)
        .unwrap_err();
    runs.refuse(&mut panel, &mut store, &stop, 11, &error)
        .unwrap();
    let session = panel.session("t").unwrap();
    assert!(!session.run.as_ref().unwrap().stopping);
    assert!(session.stop_error.is_some());
    // A start that never launched fails its run, in words, durably.
    let error = Error::Host("The agent's workspace could not be created.".into());
    runs.refuse(&mut panel, &mut store, &effect, 12, &error)
        .unwrap();
    assert!(panel.session("t").unwrap().run.is_none());
    let thread = &store.data["agentThreads.p"]["threads"][0];
    assert_eq!(thread["lastRunStatus"], "failed");
    assert!(
        thread
            .to_string()
            .contains("workspace could not be created")
    );
    assert!(!thread.to_string().contains("Host("));
}
#[test]
fn forged_run_identity_never_changes_conversation() {
    let (mut store, mut panel, _) = setup();
    let before = panel.raw_archive().clone();
    let receipt = Receipt {
        source: "run".into(),
        sequence: 0,
        event: Event::Completed {
            run: "other-run".into(),
            result: RunResult::success("forged".into(), Access::Editor),
        },
    };
    assert!(panel.provider_event(&mut store, "t", &receipt, 20).is_err());
    assert_eq!(panel.raw_archive(), &before);
    assert!(panel.session("t").unwrap().run.is_some());
}

#[test]
fn real_codex_stop_is_nonterminal_until_interrupt_acknowledgement() {
    real_codex_stop(false);
}

#[test]
fn real_codex_stop_takes_priority_over_a_pending_steer() {
    real_codex_stop(true);
}

fn real_codex_stop(steer_before_stop: bool) {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        let handle = transport::spawn(
            spec(&temp, "codex"),
            Machine::Codex(codex::Client::default()),
            vec![],
        );
        let request = serde_json::from_value(
            json!({"id":"run","cwd":temp.0,"prompt":"Original brief","imagePaths":[]}),
        )
        .unwrap();
        handle
            .send(transport::Action::Run(Box::new(request)))
            .ok()
            .unwrap();
        Ok(handle)
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        !p.session("t").unwrap().trace.rows.is_empty()
    });
    if steer_before_stop {
        panel
            .draft_mut("t")
            .unwrap()
            .insert_text("Make it blue", 99, false);
        let steer = panel.submit("t", "run", "direction", 100).unwrap();
        runs.steer(
            &mut panel,
            &mut store,
            &steer,
            100,
            Told::words("Make it blue", vec![]),
            Box::new(|| panic!("Stop must not restart the agent")),
        )
        .unwrap();
        // Do not poll before Stop: the host has not drained the steer receipt.
    }
    let stop = panel.stop("t").unwrap();
    runs.dispatch(&mut panel, &mut store, &stop, 100).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !temp.0.join("interrupt").exists() {
        runs.poll(&mut panel, &mut store, 101, 256).unwrap();
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(panel.session("t").unwrap().run.as_ref().unwrap().stopping);
    assert!(
        !panel.raw_archive()["threads"][0]["nativeRunEvents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["event"]["kind"] == "completed")
    );
    std::fs::write(temp.0.join("interrupt.release"), b"release").unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    assert_eq!(
        panel.raw_archive()["threads"][0]["lastRunStatus"],
        "cancelled"
    );
}

#[test]
fn recovery_status_is_durable_idempotent_and_failed_recovery_keeps_original_archive() {
    let (mut store, mut panel, _) = setup();
    panel.save(&mut store, 10).unwrap();
    let before = store.data["agentThreads.p"].clone();
    store.fail = true;
    assert!(Panel::load(&mut store, "p", "blank", 200).is_err());
    assert_eq!(store.data["agentThreads.p"], before);
    store.fail = false;
    let reopened = Panel::load(&mut store, "p", "blank", 200).unwrap();
    assert_eq!(
        reopened.raw_archive()["threads"][0]["lastRunStatus"],
        "interrupted"
    );
    assert_eq!(
        reopened.raw_archive()["threads"][0]["nativeInterruptedRuns"],
        json!([{"run":"run","status":"running","observedAt":200}])
    );
    let archive = reopened.raw_archive().clone();
    assert_eq!(
        Panel::load(&mut store, "p", "blank", 300)
            .unwrap()
            .raw_archive(),
        &archive
    );
}
#[test]
fn late_cleanup_is_inspection_after_new_turn_and_archival_keeps_terminal_receipt() {
    let (mut store, mut panel, _) = setup();
    let completed = Receipt {
        source: "run".into(),
        sequence: 0,
        event: Event::Completed {
            run: "run".into(),
            result: RunResult::success("Done".into(), Access::Editor),
        },
    };
    panel
        .provider_event(&mut store, "t", &completed, 20)
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Next brief", 21, false);
    panel.submit("t", "run2", "request2", 22).unwrap();
    let stopped = Receipt {
        source: "run".into(),
        sequence: 1,
        event: Event::Stopped("old cleanup".into()),
    };
    panel.provider_event(&mut store, "t", &stopped, 23).unwrap();
    assert_eq!(panel.session("t").unwrap().run.as_ref().unwrap().id, "run2");
    panel.archive_thread("t", "replacement", true, 24).unwrap();
    let cancelled = Receipt {
        source: "run2".into(),
        sequence: 0,
        event: Event::Completed {
            run: "run2".into(),
            result: RunResult::failure("cancelled", true),
        },
    };
    panel
        .provider_event(&mut store, "t", &cancelled, 25)
        .unwrap();
    let cleanup = Receipt {
        source: "run2".into(),
        sequence: 1,
        event: Event::Stopped("reaped".into()),
    };
    panel.provider_event(&mut store, "t", &cleanup, 26).unwrap();
    let archived = &panel.raw_archive()["archivedThreads"][0];
    assert_eq!(archived["id"], "t");
    assert_eq!(archived["nativeRunEvents"].as_array().unwrap().len(), 4);
    assert!(panel.session("t").is_err());
}

#[test]
fn failed_action_ack_publication_holds_stream_until_exact_retry() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude"))
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().question("question").is_some()
    });
    panel
        .choose_answer("t", "question", "question-0", "Soft")
        .unwrap();
    let answer = panel.answer_at("t", "question", false, 0).unwrap();
    runs.dispatch(&mut panel, &mut store, &answer, 100).unwrap();
    let before = panel.raw_archive().clone();
    store.fail = true;
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if runs.poll(&mut panel, &mut store, 101, 256).is_err() {
            break;
        }
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(panel.raw_archive(), &before);
    assert!(panel.session("t").unwrap().run.is_some());
    store.fail = false;
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    assert_eq!(
        panel.raw_archive()["threads"][0]["lastRunStatus"],
        "completed"
    );
}

#[test]
fn claude_steer_with_attachments_is_dispatchable() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    assert!(runs.steerable("run"));
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let mut steer = panel.submit("t", "run", "direction", 12).unwrap();
    if let pm_panel_agentpanel::model::EffectKind::Send { attachments, .. } = &mut steer.kind {
        attachments.push(json!({"name":"reference.txt","text":"blue"}));
    }
    runs.dispatch(&mut panel, &mut store, &steer, 12).unwrap();
    assert!(
        panel
            .session("t")
            .unwrap()
            .conversation
            .values()
            .any(|m| m["steering"] == true)
    );
}

#[test]
fn compatible_steer_with_and_without_attachments_is_dispatchable() {
    use pm_agents::compatible::{self, ChatHost, Saved};
    use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};
    #[derive(Debug)]
    struct Held(Mutex<mpsc::Receiver<()>>);
    impl ChatHost for Held {
        fn saved(&self) -> Option<Saved> {
            let _ = self.0.lock().unwrap().recv_timeout(Duration::from_secs(5));
            None
        }
        fn key(&self, _: &str) -> Option<String> {
            None
        }
        fn stream(
            &self,
            _: &str,
            _: Option<&str>,
            _: Vec<u8>,
            _: &AtomicBool,
            _: &mut dyn FnMut(&[u8]) -> Result<(), String>,
        ) -> Result<u16, String> {
            panic!("no network")
        }
    }
    for attached in [false, true] {
        let (mut store, mut panel, effect) = setup();
        let mut runs = ProviderRuns::default();
        let (release, held) = mpsc::channel();
        let handle = compatible::start(
            Arc::new(Held(Mutex::new(held))),
            compatible::Run {
                id: "run".into(),
                prompt: "Original brief".into(),
                model: None,
                effort: None,
                access: Access::Editor,
                instructions: String::new(),
                images: vec![],
                tools: ("unused".into(), vec![]),
                tool_env: Default::default(),
                allowed: vec![],
            },
        );
        runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
            .unwrap();
        panel
            .draft_mut("t")
            .unwrap()
            .insert_text("Make it blue", 11, false);
        let mut steer = panel.submit("t", "run", "direction", 12).unwrap();
        if attached
            && let pm_panel_agentpanel::model::EffectKind::Send { attachments, .. } =
                &mut steer.kind
        {
            attachments.push(json!({"name":"reference.txt","text":"blue"}));
        }
        let result = runs.dispatch(&mut panel, &mut store, &steer, 12);
        release.send(()).unwrap();
        result.unwrap();
    }
}

#[test]
fn rejected_steer_restarts_with_original_and_directions() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    let mismatched = transport::spawn(
        spec(&temp, "idle"),
        Machine::Claude(claude::Client::new(
            "other-run".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(mismatched))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    let prompt = runs.continued_request("run", "Make it blue").unwrap();
    assert!(prompt.contains("ORIGINAL REQUEST\nOriginal brief"));
    assert!(prompt.contains("NEW DIRECTION\nMake it blue"));
    let restarted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let called = restarted.clone();
    let restart_spec = spec(&temp, "idle");
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec![]),
        Box::new(move || {
            called.store(true, Ordering::SeqCst);
            Ok(transport::spawn(
                restart_spec,
                Machine::Claude(claude::Client::new(
                    "run".into(),
                    Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                    0,
                )),
                vec![claude::user_message(&prompt, &[])],
            ))
        }),
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while !restarted.load(Ordering::SeqCst) && Instant::now() < end {
        runs.poll(&mut panel, &mut store, 13, 256).unwrap();
        thread::sleep(Duration::from_millis(2));
    }
    assert!(restarted.load(Ordering::SeqCst));
    // No visible restart wording: the fallback is silent.
    runs.poll(&mut panel, &mut store, 14, 256).unwrap();
    let trail = format!("{:?}", panel.session("t").unwrap().trace.rows);
    assert!(!trail.contains("Restarted"), "{trail}");
    let next = runs.continued_request("run", "Keep it short").unwrap();
    assert!(next.contains("Original brief"));
    assert!(next.contains("Make it blue\n\nKeep it short"));
    assert!(panel.session("t").unwrap().run.is_some());
}
/// Design review, round eight: a refused direction was announced as the
/// agent's own answer, in its voice, with a raw error, and the reply
/// folding hid it or took it for the turn's reply. The person's message
/// says it wasn't delivered; the run's reply never does.
#[test]
fn failed_steer_reads_as_not_delivered_on_its_message() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    runs.refuse(&mut panel, &mut store, &steer, 13, &Error::Busy)
        .unwrap();
    runs.poll(&mut panel, &mut store, 14, 256).unwrap();
    let session = panel.session("t").unwrap();
    assert!(!format!("{:?}", session.trace.rows).contains("could not be delivered"));
    assert_eq!(
        session.conversation.get(steer.message_id().unwrap()).unwrap().value["delivery"],
        "failed"
    );
}

#[test]
fn exec_steer_restarts_and_preserves_attachment_metadata() {
    let temp = Temp::new();
    let (mut store, mut panel, mut effect) = setup();
    let context = json!({"kind":"layer","id":"original-target"});
    if let pm_panel_agentpanel::model::EffectKind::Send { attachments, .. } = &mut effect.kind {
        attachments
            .push(json!({"name":"original.txt","content":"original", "targetContext":context}));
    }
    let handle = transport::spawn(
        spec(&temp, "idle"),
        Machine::CodexExec {
            client: pm_agents::codex_exec::Client::new(
                "run".into(),
                Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                0,
            ),
            output: temp.0.join("result"),
        },
        vec![],
    );
    assert!(handle.supports_steering());
    assert!(!handle.supports_live_steering());
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let mut steer = panel.submit("t", "run", "direction", 12).unwrap();
    if let pm_panel_agentpanel::model::EffectKind::Send { attachments, .. } = &mut steer.kind {
        attachments
            .push(json!({"name":"new.txt","content":"blue","targetContext":{"id":"new-target"}}));
    }
    let continued = runs.continuation_effect(&steer).unwrap();
    if let pm_panel_agentpanel::model::EffectKind::Send { attachments, .. } = &continued.kind {
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0]["targetContext"], context);
        assert_eq!(attachments[1]["targetContext"]["id"], "new-target");
    } else {
        panic!("expected send");
    }
    let prompt = runs.continued_request("run", "Make it blue").unwrap();
    assert!(prompt.contains("ORIGINAL REQUEST\nOriginal brief"));
    assert!(prompt.contains("NEW DIRECTION\nMake it blue"));
    let restarted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let called = restarted.clone();
    let restart_spec = spec(&temp, "idle");
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec![]),
        Box::new(move || {
            called.store(true, Ordering::SeqCst);
            Ok(transport::spawn(
                restart_spec,
                Machine::Claude(claude::Client::new(
                    "run".into(),
                    Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                    0,
                )),
                vec![],
            ))
        }),
    )
    .unwrap();
    assert!(restarted.load(Ordering::SeqCst));
    assert!(runs.steerable("run"));
    runs.poll(&mut panel, &mut store, 14, 256).unwrap();
    assert!(!format!("{:?}", panel.session("t").unwrap().trace.rows).contains("Restarted"));
    // Same turn: the run, its start time and the steering message are kept.
    let session = panel.session("t").unwrap();
    assert_eq!(session.run.as_ref().unwrap().started_at, 10);
}

#[test]
fn claude_queued_steer_publishes_last_result_after_stdin_closes() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude-steer"))
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().trace.rows.values().any(|row| {
            row["text"]
                .as_str()
                .is_some_and(|text| text.contains("First answer"))
        })
    });
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec![]),
        Box::new(|| panic!("live stdin must accept the steer")),
    )
    .unwrap();
    assert_eq!(
        panel.session("t").unwrap().run.as_ref().unwrap().started_at,
        10
    );
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    let settled = runs.take_settled();
    assert_eq!(settled.len(), 1);
    assert_eq!(
        settled[0].1,
        RunResult::success("Blue answer".into(), Access::Editor)
    );
}

#[test]
fn claude_steer_mid_tool_call_reaches_the_cli_in_the_same_run() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude-tool-steer"))
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t")
            .unwrap()
            .trace
            .rows
            .values()
            .any(|row| row["kind"] == "tool")
    });
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec![]),
        Box::new(|| panic!("a live steer must not restart the run")),
    )
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    let trail = format!("{:?}", panel.session("t").unwrap().trace.rows);
    assert!(!trail.contains("Restarted"), "{trail}");
    let settled = runs.take_settled();
    assert_eq!(settled.len(), 1);
    assert_eq!(
        settled[0].1,
        RunResult::success("Blue answer".into(), Access::Editor)
    );
}

#[test]
fn claude_rapid_steers_reach_the_same_run_in_order() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude-double-steer"))
    })
    .unwrap();
    for (direction, request, now) in [
        ("Make it blue", "first", 11),
        ("Keep it short", "second", 12),
    ] {
        panel
            .draft_mut("t")
            .unwrap()
            .insert_text(direction, now, false);
        let steer = panel.submit("t", "run", request, now).unwrap();
        runs.steer(
            &mut panel,
            &mut store,
            &steer,
            now,
            Told::words(direction, vec![]),
            Box::new(|| panic!("live stdin must accept both directions")),
        )
        .unwrap();
    }
    assert_eq!(
        panel.session("t").unwrap().run.as_ref().unwrap().started_at,
        10
    );
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    assert_eq!(
        runs.take_settled(),
        vec![(
            "run".to_owned(),
            RunResult::success("Short blue answer".into(), Access::Editor)
        )]
    );
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Now center it", 101, false);
    let follow_up = panel.submit("t", "next-run", "follow-up", 102).unwrap();
    assert!(matches!(
        follow_up.kind,
        EffectKind::Send { steer: false, .. }
    ));
    assert_eq!(follow_up.target.run.as_deref(), Some("next-run"));
    assert_eq!(
        panel.session("t").unwrap().run.as_ref().unwrap().started_at,
        102
    );
}

#[test]
fn steering_a_held_turn_discards_its_previous_completion() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    assert!(runs.orchestrate("run"));
    runs.inject(
        "run",
        Event::Completed {
            run: "run".into(),
            result: RunResult::success("Old answer".into(), Access::Editor),
        },
    );
    runs.poll(&mut panel, &mut store, 11, 16).unwrap();
    assert!(runs.held("run"));
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 12, false);
    let steer = panel.submit("t", "run", "direction", 13).unwrap();
    let replacement = peer(&temp, "idle");
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        13,
        Told::words("Make it blue", vec![]),
        Box::new(move || Ok(replacement)),
    )
    .unwrap();
    assert!(!runs.held("run"));
    assert!(runs.take_ended().is_empty());
    runs.release("run");
    runs.poll(&mut panel, &mut store, 14, 16).unwrap();
    assert!(panel.session("t").unwrap().run.is_some());
    assert!(runs.take_settled().is_empty());
}

/// Subagent 3: a direction sent while the host checked a finished turn
/// restarted it in a new process, yet the check queued for the turn it
/// replaced stayed queued and settled (or stopped) the new one. The host
/// is told the turn restarted; a live direction says it didn't.
#[test]
fn a_direction_says_when_it_restarted_the_turn_and_drops_the_replaced_turns_check() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.completion_gate();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude-tool-steer"))
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t")
            .unwrap()
            .trace
            .rows
            .values()
            .any(|row| row["kind"] == "tool")
    });
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let live = panel.submit("t", "run", "direction", 12).unwrap();
    let restarted = runs
        .steer(
            &mut panel,
            &mut store,
            &live,
            12,
            Told::words("Make it blue", vec![]),
            Box::new(|| panic!("a live steer must not restart the run")),
        )
        .unwrap();
    assert!(!restarted);
    let end = Instant::now() + Duration::from_secs(5);
    while !runs.held("run") {
        assert!(Instant::now() < end, "the turn never finished");
        runs.poll(&mut panel, &mut store, 100, 256).unwrap();
        thread::sleep(Duration::from_millis(2));
    }
    // The host checks the finished turn.
    runs.release("run");
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it red", 101, false);
    let held = panel.submit("t", "run", "direction", 102).unwrap();
    let replacement = peer(&temp, "idle");
    let restarted = runs
        .steer(
            &mut panel,
            &mut store,
            &held,
            102,
            Told::words("Make it red", vec![]),
            Box::new(move || Ok(replacement)),
        )
        .unwrap();
    assert!(restarted);
    assert!(runs.take_finalizing().is_empty());
    assert!(!runs.held("run"));
    assert!(runs.live("run").is_some());
}

#[test]
fn a_repair_answers_in_a_message_of_its_own() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    assert!(runs.orchestrate("run"));
    let answer = |text: &str| Event::Trace {
        run: "run".into(),
        value: json!({"kind":"answer","text":text}),
    };
    runs.inject("run", answer("Done."));
    runs.inject(
        "run",
        Event::Completed {
            run: "run".into(),
            result: RunResult::success("Done.".into(), Access::Editor),
        },
    );
    runs.poll(&mut panel, &mut store, 11, 16).unwrap();
    assert!(runs.held("run"));
    // The check failed: the next turn runs in a new process, which answers
    // straight away, with no step between.
    runs.resume("run", peer(&temp, "idle")).unwrap();
    runs.inject("run", answer("Actually blocked."));
    runs.poll(&mut panel, &mut store, 12, 16).unwrap();
    let texts: Vec<_> = panel
        .session("t")
        .unwrap()
        .trace
        .rows
        .values()
        .filter(|row| row["kind"] == "text")
        .map(|row| row["text"].clone())
        .collect();
    assert_eq!(texts, [json!("Done."), json!("Actually blocked.")]);
}

#[test]
fn the_answer_a_run_settles_on_stays_its_reply_with_a_status_after_it() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    let trace = |value: Value| Event::Trace {
        run: "run".into(),
        value,
    };
    runs.inject("run", trace(json!({"kind":"answer","text":"authored"})));
    runs.inject("run", trace(json!({"kind":"answer-end"})));
    runs.inject("run", trace(json!({"kind":"answer","text":"status"})));
    runs.inject(
        "run",
        Event::Completed {
            run: "run".into(),
            result: RunResult::success("authored".into(), Access::Editor),
        },
    );
    runs.poll(&mut panel, &mut store, 11, 16).unwrap();
    let session = panel.session("t").unwrap();
    assert!(session.run.is_none());
    let steps = session.conversation.last().unwrap().value["steps"]
        .as_array()
        .unwrap()
        .clone();
    let replies: Vec<_> = steps
        .iter()
        .filter(|step| step["reply"] == true)
        .map(|step| step["text"].clone())
        .collect();
    assert_eq!(replies, [json!("authored")]);
    assert!(steps.iter().any(|step| step["text"] == "status"));
}

/// Subagent 3: a direction sent after the host settled a held turn (its
/// checks passed, its session kept) restarted it, so the new work went
/// unchecked and the thread kept the replaced turn's session. A settled
/// turn takes no restart: the direction waits to be the next turn.
#[test]
fn a_direction_after_the_turn_settled_waits_to_be_the_next_turn() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    assert!(runs.orchestrate("run"));
    runs.inject(
        "run",
        Event::Completed {
            run: "run".into(),
            result: RunResult::success("Done.".into(), Access::Editor),
        },
    );
    runs.poll(&mut panel, &mut store, 11, 16).unwrap();
    assert!(runs.held("run") && !runs.releasing("run"));
    runs.complete("run");
    assert!(runs.releasing("run"));
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 12, false);
    let steer = panel.submit("t", "run", "direction", 13).unwrap();
    runs.steer_live(&mut panel, &mut store, &steer, 13, Told::words("Make it blue", vec![]))
        .unwrap();
    // Round eight (Subagent 3): saved as waiting at once, not with the next
    // checkpoint, since whoever sent it is told it waits.
    assert!(
        store.data["agentThreads.p"]["threads"][0]["conversation"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "Make it blue" && m["delivery"] == "queued")
    );
    // The settled turn ends with its own answer at the next poll.
    assert!(runs.held("run"));
    runs.poll(&mut panel, &mut store, 14, 16).unwrap();
    assert_eq!(runs.take_settled().len(), 1);
    let session = panel.session("t").unwrap();
    assert!(session.run.is_none());
    assert!(
        session
            .conversation
            .values()
            .any(|m| m["text"] == "Make it blue" && m["delivery"] == "queued")
    );
}

/// Build eleven: a live direction archives the run's steps so far, cut
/// mid-sentence, before the run answers it. Refused, its message left the
/// thread for the queue but the cut stayed: "Reading what" and "this
/// project remembers." read as two paragraphs until the turn ended.
#[test]
fn a_refused_direction_leaves_the_thought_it_cut_whole() {
    let (mut store, mut panel, _effect) = setup();
    let mut runs = ProviderRuns::default();
    let thought = |panel: &mut Panel, sequence: u64, text: &str| {
        panel
            .receive(
                "t",
                "run",
                sequence,
                pm_panel_agentpanel::model::Update::Trace(json!({"kind":"thought","text":text})),
                10 + sequence,
            )
            .unwrap();
    };
    thought(&mut panel, 1, "Reading what ");
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 12, false);
    let steer = panel.submit("t", "run", "direction", 13).unwrap();
    thought(&mut panel, 2, "this ");
    runs.steer_live(
        &mut panel,
        &mut store,
        &steer,
        14,
        Told::words("Make it blue", vec![]),
    )
    .unwrap();
    thought(&mut panel, 3, "project remembers.");
    let session = panel.session("t").unwrap();
    assert!(!session.conversation.values().any(|m| m["role"] == "trace"));
    let thoughts: Vec<_> = session
        .trace
        .rows
        .values()
        .filter(|row| row["kind"] == "thought")
        .collect();
    assert_eq!(thoughts.len(), 1, "{thoughts:?}");
    assert_eq!(thoughts[0]["label"], "Reading what this project remembers.");
    assert_eq!(thoughts[0]["live"], true);
    assert_eq!(
        session
            .conversation
            .get(steer.message_id().unwrap())
            .unwrap()
            .value["delivery"],
        "queued"
    );
}

/// The same for the reply: a tool the run finished while its direction was
/// out reads as finished, and the reply it was writing reads as one.
#[test]
fn a_refused_direction_leaves_the_reply_it_cut_whole() {
    let (mut store, mut panel, _effect) = setup();
    let mut runs = ProviderRuns::default();
    let event = |panel: &mut Panel, sequence: u64, value: Value| {
        panel
            .receive(
                "t",
                "run",
                sequence,
                pm_panel_agentpanel::model::Update::Trace(value),
                10 + sequence,
            )
            .unwrap();
    };
    event(
        &mut panel,
        1,
        json!({"kind":"tool-start","itemId":"look","toolName":"read","label":"Reading"}),
    );
    event(
        &mut panel,
        2,
        json!({"kind":"answer","text":"The tagline is"}),
    );
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 12, false);
    let steer = panel.submit("t", "run", "direction", 13).unwrap();
    event(
        &mut panel,
        3,
        json!({"kind":"tool-end","itemId":"look","output":"done","isError":false}),
    );
    runs.steer_live(
        &mut panel,
        &mut store,
        &steer,
        14,
        Told::words("Make it blue", vec![]),
    )
    .unwrap();
    event(
        &mut panel,
        4,
        json!({"kind":"answer","text":" Never run dry."}),
    );
    let session = panel.session("t").unwrap();
    assert!(!session.conversation.values().any(|m| m["role"] == "trace"));
    let rows: Vec<_> = session.trace.rows.values().collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["status"], "done");
    assert_eq!(rows[1]["text"], "The tagline is Never run dry.");
    // A later live row takes an id the restored steps don't hold.
    event(&mut panel, 5, json!({"kind":"answer-end"}));
    event(&mut panel, 6, json!({"kind":"thought","text":"Checking"}));
    let ids: Vec<_> = panel
        .session("t")
        .unwrap()
        .trace
        .rows
        .values()
        .map(|row| row["id"].clone())
        .collect();
    let unique: std::collections::BTreeSet<_> = ids.iter().map(Value::to_string).collect();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
}

/// Subagent 3, round four: once the host settled a held turn, a failed
/// save of its completion let it leave the fence, so a direction sent
/// before the retry could restart its shut-down process with no check, and
/// the retry held the completion again. It stays settling until the
/// completion is saved.
#[test]
fn a_settled_turn_stays_settling_until_its_completion_is_saved() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    assert!(runs.orchestrate("run"));
    runs.inject(
        "run",
        Event::Completed {
            run: "run".into(),
            result: RunResult::success("Done.".into(), Access::Editor),
        },
    );
    runs.poll(&mut panel, &mut store, 11, 16).unwrap();
    assert_eq!(runs.take_ended().len(), 1);
    runs.complete("run");
    store.fail = true;
    assert!(runs.poll(&mut panel, &mut store, 12, 16).is_err());
    assert!(!runs.held("run"));
    assert!(runs.releasing("run"));
    assert!(!runs.live_steerable("run"));
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 13, false);
    let steer = panel.submit("t", "run", "direction", 14).unwrap();
    runs.steer_live(&mut panel, &mut store, &steer, 14, Told::words("Make it blue", vec![]))
        .unwrap();
    store.fail = false;
    runs.poll(&mut panel, &mut store, 15, 16).unwrap();
    assert!(
        runs.take_ended().is_empty(),
        "its completion was held again"
    );
    assert_eq!(runs.take_settled().len(), 1);
    assert!(!runs.releasing("run"));
    let session = panel.session("t").unwrap();
    assert!(session.run.is_none());
    assert!(
        session
            .conversation
            .values()
            .any(|m| m["text"] == "Make it blue" && m["delivery"] == "queued")
    );
}

/// Subagent 3, round five: Stop, or the window closing, after the host
/// settled a held turn (its checks passed, its session kept) but before its
/// completion was saved turned its answer into a cancellation. It ends as
/// it finished.
#[test]
fn a_stop_or_a_close_after_the_turn_settled_keeps_its_answer() {
    for close in [false, true] {
        let temp = Temp::new();
        let (mut store, mut panel, effect) = setup();
        let mut runs = ProviderRuns::default();
        runs.start(&mut panel, &mut store, &effect, 10, || {
            Ok(peer(&temp, "idle"))
        })
        .unwrap();
        assert!(runs.orchestrate("run"));
        runs.inject(
            "run",
            Event::Completed {
                run: "run".into(),
                result: RunResult::success("Done.".into(), Access::Editor),
            },
        );
        runs.poll(&mut panel, &mut store, 11, 16).unwrap();
        assert_eq!(runs.take_ended().len(), 1);
        runs.complete("run");
        if close {
            runs.cancel_all();
        } else {
            let stop = panel.stop("t").unwrap();
            runs.dispatch(&mut panel, &mut store, &stop, 12).unwrap();
        }
        assert!(runs.take_ended().is_empty(), "close: {close}");
        assert!(runs.releasing("run"));
        runs.poll(&mut panel, &mut store, 13, 16).unwrap();
        assert_eq!(
            runs.take_settled(),
            [(
                "run".to_owned(),
                RunResult::success("Done.".into(), Access::Editor)
            )],
            "close: {close}"
        );
        let session = panel.session("t").unwrap();
        assert!(session.run.is_none());
        assert!(session.stop_error.is_none());
        assert_eq!(
            store.data["agentThreads.p"]["threads"][0]["lastRunStatus"],
            "completed"
        );
    }
}

/// Subagent 3, round five: a turn steered live (red, then blue) and then
/// interrupted resumed as red: the request saved for its recovery held the
/// words it started with, and nothing else the thread keeps carried blue. A
/// direction the run takes, live or by restarting its turn, is saved with
/// that request, as it was sent.
/// The run's request, as the host admits it before launching it.
fn admit_for_recovery(panel: &mut Panel, temp: &Temp) {
    let settings = panel.session("t").unwrap().settings.clone();
    let request = pm_agents::launch::Request {
        run: "run".into(),
        prompt: "Original brief".into(),
        provider: settings.provider,
        model: None,
        effort: None,
        access: settings.access,
        approval: settings.approval,
        computer_consent: false,
        workspace: temp.0.clone(),
        images: vec![],
        role: None,
        files: vec![],
        project: None,
    };
    panel
        .host_admitted_request("t", "run", &request, &settings)
        .unwrap();
}
/// The request saved for the run's recovery.
fn saved_for_recovery(store: &Memory) -> Value {
    store.data["agentThreads.p"]["threads"][0]["nativeRunRequest"].clone()
}
#[test]
fn a_direction_the_turn_took_is_saved_with_its_request_for_recovery() {
    // Live, on a harness that reads a word mid-turn.
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude-tool-steer"))
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t")
            .unwrap()
            .trace
            .rows
            .values()
            .any(|row| row["kind"] == "tool")
    });
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let mut steer = panel.submit("t", "run", "direction", 12).unwrap();
    panel.track_live_direction(&mut steer).unwrap();
    runs.steer_live(&mut panel, &mut store, &steer, 12, Told::words("Make it blue", vec![]))
        .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    assert_eq!(
        saved_for_recovery(&store)["request"]["prompt"],
        "Original brief"
    );
    assert_eq!(
        saved_for_recovery(&store)["directions"],
        json!([{"words":"Make it blue","images":[],"message":steer.message_id()}])
    );
    // By restarting the turn, where the harness can't (`codex exec`).
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let handle = transport::spawn(
        spec(&temp, "idle"),
        Machine::CodexExec {
            client: pm_agents::codex_exec::Client::new(
                "run".into(),
                Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                0,
            ),
            output: temp.0.join("result"),
        },
        vec![],
    );
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    let restart_spec = spec(&temp, "idle");
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec!["blue.png".into()]),
        Box::new(move || {
            Ok(transport::spawn(
                restart_spec,
                Machine::Claude(claude::Client::new(
                    "run".into(),
                    Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                    0,
                )),
                vec![],
            ))
        }),
    )
    .unwrap();
    panel.save(&mut store, 13).unwrap();
    assert_eq!(
        saved_for_recovery(&store)["directions"],
        json!([{"words":"Make it blue","images":["blue.png"],"message":steer.message_id()}])
    );
}

/// Subagent 3, round seven: a host direction was saved for recovery only
/// with the next checkpoint, up to a second after it went in, so the app
/// stopping then left it out of the Resume while its message read as sent.
/// It is saved before it goes in, its message settled in the same save: a
/// reopened project shows it sent and its Resume asks it. One that can't go
/// in reads as not delivered, and no Resume asks it.
#[test]
fn a_host_direction_is_saved_with_its_message_before_it_goes_in() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let codex_exec = |temp: &Temp| {
        transport::spawn(
            spec(temp, "idle"),
            Machine::CodexExec {
                client: pm_agents::codex_exec::Client::new(
                    "run".into(),
                    Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                    0,
                ),
                output: temp.0.join("result"),
            },
            vec![],
        )
    };
    let handle = codex_exec(&temp);
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    let reopened = |store: &Memory, now| {
        let mut copy = Memory {
            data: store.data.clone(),
            ..Memory::default()
        };
        Panel::load(&mut copy, "p", "blank", now).unwrap()
    };
    let delivery = |panel: &Panel, effect: &Effect| {
        panel
            .session("t")
            .unwrap()
            .conversation
            .get(effect.message_id().unwrap())
            .unwrap()
            .value
            .get("delivery")
            .cloned()
    };
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let mut blue = panel.submit("t", "run", "direction", 12).unwrap();
    panel.track_live_direction(&mut blue).unwrap();
    let restart = codex_exec(&temp);
    let restarted = runs
        .steer(
            &mut panel,
            &mut store,
            &blue,
            12,
            Told::words("Make it blue", vec![]),
            Box::new(move || Ok(restart)),
        )
        .unwrap();
    assert!(restarted);
    // The app stops here: nothing more is saved.
    assert_eq!(delivery(&reopened(&store, 13), &blue), None);
    assert_eq!(
        saved_for_recovery(&store)["directions"],
        json!([{"words":"Make it blue","images":[],"message":blue.message_id()}])
    );
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it red", 14, false);
    let mut red = panel.submit("t", "run", "direction", 14).unwrap();
    panel.track_live_direction(&mut red).unwrap();
    assert!(
        runs.steer(
            &mut panel,
            &mut store,
            &red,
            14,
            Told::words("Make it red", vec![]),
            Box::new(|| Err(Error::Host("The agent could not start.".into()))),
        )
        .is_err()
    );
    assert_eq!(delivery(&reopened(&store, 15), &red), Some(json!("failed")));
    assert_eq!(delivery(&reopened(&store, 15), &blue), None);
    assert_eq!(
        saved_for_recovery(&store)["directions"],
        json!([{"words":"Make it blue","images":[],"message":blue.message_id()}])
    );
}

/// Subagent 3: the run before the latest was found from the rows runs
/// left, so a turn that left none (a reply only, or a stop before its
/// first step) was passed over: the next run went cold, or continued an
/// older session past it. The thread keeps the run admitted before its
/// latest, and saves it.
#[test]
fn the_previous_run_is_the_one_admitted_before_even_without_rows() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    runs.inject(
        "run",
        Event::Completed {
            run: "run".into(),
            result: RunResult::success("Done.".into(), Access::Editor),
        },
    );
    runs.poll(&mut panel, &mut store, 11, 16).unwrap();
    let session = panel.session("t").unwrap();
    assert!(session.run.is_none());
    assert!(
        !session.conversation.values().any(|m| m["runId"] == "run"),
        "the turn left no row of its own"
    );
    panel.draft_mut("t").unwrap().insert_text("Next", 12, false);
    panel.submit("t", "next", "second", 13).unwrap();
    assert_eq!(
        panel.session("t").unwrap().previous_run("next"),
        Some("run")
    );
}

/// Subagent 3: a reply matched any row that held its words, so "ready."
/// marked "Not ready." as the turn's answer, and an answer streamed in two
/// messages marked neither. Only rows that say it whole are the reply.
#[test]
fn the_reply_is_only_rows_that_say_it_whole() {
    let settle = |rows: &[&str], answer: &str| {
        let temp = Temp::new();
        let (mut store, mut panel, effect) = setup();
        let mut runs = ProviderRuns::default();
        runs.start(&mut panel, &mut store, &effect, 10, || {
            Ok(peer(&temp, "idle"))
        })
        .unwrap();
        for (i, text) in rows.iter().enumerate() {
            if i > 0 {
                runs.inject(
                    "run",
                    Event::Trace {
                        run: "run".into(),
                        value: json!({"kind":"answer-end"}),
                    },
                );
            }
            runs.inject(
                "run",
                Event::Trace {
                    run: "run".into(),
                    value: json!({"kind":"answer","text":text}),
                },
            );
        }
        runs.inject(
            "run",
            Event::Completed {
                run: "run".into(),
                result: RunResult::success(answer.into(), Access::Editor),
            },
        );
        runs.poll(&mut panel, &mut store, 11, 16).unwrap();
        let session = panel.session("t").unwrap();
        assert!(session.run.is_none());
        let messages: Vec<Value> = session.conversation.values().cloned().collect();
        let trace = messages
            .iter()
            .rev()
            .find(|m| m["role"] == "trace")
            .unwrap();
        let replies: Vec<Value> = trace["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step["reply"] == true)
            .map(|step| step["text"].clone())
            .collect();
        let last = messages.last().unwrap();
        let own = (last["role"] == "assistant").then(|| last["text"].clone());
        (replies, own)
    };
    // A row that holds the answer's words among others isn't the answer.
    assert_eq!(
        settle(&["Not ready."], "ready."),
        (vec![], Some(json!("ready.")))
    );
    // An answer streamed in two messages is the reply in both.
    assert_eq!(
        settle(&["First.", "Second.", "Checking."], "First.\n\nSecond."),
        (vec![json!("First."), json!("Second.")], None)
    );
    // The last row that says it whole wins over an earlier one.
    assert_eq!(
        settle(&["Done.", "Checking.", "Done."], "Done."),
        (vec![json!("Done.")], None)
    );
    // Round three: a row's own spacing holds, so other wording is no reply.
    assert_eq!(
        settle(&["Title: “NOW HERE”"], "Title: “NOWHERE”"),
        (vec![], Some(json!("Title: “NOWHERE”")))
    );
    // Between rows a space may be or not.
    assert_eq!(
        settle(&["First.", "Second."], "First. Second."),
        (vec![json!("First."), json!("Second.")], None)
    );
}

#[test]
fn rejected_steer_with_failed_restart_reports_a_quiet_notice() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    let mismatched = transport::spawn(
        spec(&temp, "idle"),
        Machine::Claude(claude::Client::new(
            "other-run".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(mismatched))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec![]),
        Box::new(|| Err(Error::Host("synthetic restart refused".into()))),
    )
    .unwrap();
    let message = steer.message_id().unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().conversation.get(message).unwrap().value["delivery"] == "failed"
    });
    // Round eight (design review): its message says so, never the run.
    let rows = format!("{:?}", panel.session("t").unwrap().trace.rows);
    assert!(!rows.contains("could not be delivered"), "{rows}");
    assert!(panel.session("t").unwrap().run.is_some());
}

/// Sol, round eight: a direction from the composer was saved for recovery
/// only once the run took it, with the next checkpoint, so the app stopping
/// in between left its message failed and its Resume without it, though the
/// run had it. It is saved before it goes in: a reopened project shows it
/// sent and its Resume asks it. One the run refuses is taken back at once
/// and waits to be the next turn.
#[test]
fn a_composer_direction_is_saved_with_its_message_before_it_goes_in() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let (handle, actions, _events) = transport::worker(Surface::Compatible);
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let mut blue = panel.submit("t", "run", "direction", 11).unwrap();
    panel.track_live_direction(&mut blue).unwrap();
    runs.steer_live(&mut panel, &mut store, &blue, 11, Told::words("Make it blue", vec![]))
        .unwrap();
    // It went in, and the run hasn't answered: the app stops now.
    let (action, reply) = actions.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(action, pm_agents::transport::Action::Steer { .. }));
    let message = blue.message_id().unwrap();
    assert_eq!(
        saved_for_recovery(&store)["directions"],
        json!([{"words":"Make it blue","images":[],"message":message}])
    );
    let mut copy = Memory {
        data: store.data.clone(),
        ..Default::default()
    };
    let reopened = Panel::load(&mut copy, "p", "t", 20).unwrap();
    let row = &reopened.session("t").unwrap().conversation.get(message).unwrap().value;
    assert_eq!(row.get("delivery"), None, "{row}");
    // Refused instead: taken back at once, it waits to be the next turn.
    reply.unwrap().send(false).unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().conversation.get(message).unwrap().value["delivery"] == "queued"
    });
    assert_eq!(saved_for_recovery(&store)["directions"], json!([]));
}

/// Sol, round eight: a direction was kept for recovery before the run
/// answered, so at the 1 MiB the saved request keeps, it pushed out the
/// oldest one the run had taken, and the run refusing it didn't bring that
/// one back. Only directions the run answered cost each other their place.
#[test]
fn a_refused_direction_never_costs_a_taken_one_its_place() {
    let temp = Temp::new();
    let (mut store, mut panel, _effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let words = |at: usize| Told::words(&"w".repeat(250 * 1024 + at), vec![]);
    let message = |at: usize| format!("m{at}");
    for at in 0..4 {
        panel.host_accepted_direction("t", "run", Some(&message(at)), &words(at), 20);
        panel.host_settled_directions("t", "run", 20);
    }
    // Past the 1 MiB before the run answers, and refused.
    panel.host_accepted_direction("t", "run", Some(&message(4)), &words(4), 21);
    panel.host_refused_direction("t", "run", Some(&message(4)), &words(4), 22);
    panel.save(&mut store, 23).unwrap();
    let saved = saved_for_recovery(&store);
    let kept = |saved: &Value| {
        saved["directions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|direction| direction["message"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(&saved), ["m0", "m1", "m2", "m3"]);
    assert_eq!(saved["directionsDropped"], Value::Null);
    // Taken, it does cost the oldest its place.
    panel.host_accepted_direction("t", "run", Some(&message(5)), &words(5), 24);
    panel.host_settled_directions("t", "run", 25);
    panel.save(&mut store, 26).unwrap();
    let saved = saved_for_recovery(&store);
    assert_eq!(kept(&saved), ["m1", "m2", "m3", "m5"]);
    assert_eq!(saved["directionsDropped"], 1);
}

/// Subagent 3, round eight: a direction another thread sent (`thread_send`)
/// isn't the composer's, so when the run couldn't take it at all, busy or
/// unable to restart, its message still read as sent. It reads as not
/// delivered, saved at once.
#[test]
fn a_direction_from_another_thread_the_run_cant_take_reads_as_not_delivered() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "idle"))
    })
    .unwrap();
    let sent = panel
        .send_message("t", "Make it blue", &[], "run", "direction", 11)
        .unwrap();
    runs.refuse(&mut panel, &mut store, &sent, 12, &Error::Busy)
        .unwrap();
    let session = panel.session("t").unwrap();
    let row = &session.conversation.get(sent.message_id().unwrap()).unwrap().value;
    assert_eq!(row["delivery"], "failed");
    assert!(
        store.data["agentThreads.p"]["threads"][0]["conversation"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "Make it blue" && m["delivery"] == "failed")
    );
    assert!(!format!("{:?}", session.trace.rows).contains("could not be delivered"));
}

/// Subagent 3, round eight: a direction from the composer the run took live
/// was left to the host's next restart to carry, and when the host's next
/// direction was refused and its restart failed, the host went back to
/// before it, so nothing asked the composer's again. It is asked with what
/// the run took live once more.
#[test]
fn a_composer_direction_the_run_took_outlives_a_refused_host_direction() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let (handle, actions, _events) = transport::worker(Surface::Compatible);
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    let answer = |accept: bool| {
        let (_, reply) = actions.recv_timeout(Duration::from_secs(3)).unwrap();
        reply.unwrap().send(accept).unwrap();
    };
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let mut blue = panel.submit("t", "run", "direction", 11).unwrap();
    panel.track_live_direction(&mut blue).unwrap();
    runs.steer_live(&mut panel, &mut store, &blue, 11, Told::words("Make it blue", vec![]))
        .unwrap();
    answer(true);
    let taken = blue.message_id().unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().conversation.get(taken).unwrap().value.get("delivery").is_none()
    });
    let live = vec![(Told::words("Make it blue", vec![]).prompt(), vec![])];
    assert_eq!(runs.live_directions("run"), live);
    // The host's direction carries it, then the run refuses that one and
    // its restart fails.
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Keep it short", 12, false);
    let short = panel.submit("t", "run", "direction", 12).unwrap();
    runs.steer(
        &mut panel,
        &mut store,
        &short,
        12,
        Told::words("Keep it short", vec![]),
        Box::new(|| Err(Error::Host("synthetic restart refused".into()))),
    )
    .unwrap();
    assert!(runs.live_directions("run").is_empty(), "the host's request carries it");
    answer(false);
    let refused = short.message_id().unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().conversation.get(refused).unwrap().value["delivery"] == "failed"
    });
    assert_eq!(runs.live_directions("run"), live);
    // Taken back in the save that tells the person, with no event after it
    // to save it later: a Resume after a crash here never asks it.
    let saved = saved_for_recovery(&store)["directions"].to_string();
    assert!(!saved.contains("Keep it short"), "{saved}");
}

/// Subagent 3, round six: a direction the run refused, whose restart then
/// failed too, stayed saved with the turn's request while the person was
/// told to send it again, so a recovery would ask it anyway, and so would
/// the turn's next restart. Neither does; one a restart carries is saved,
/// once.
#[test]
fn a_direction_the_person_is_told_to_send_again_is_not_asked_later() {
    let refusing = |temp: &Temp| {
        transport::spawn(
            spec(temp, "idle"),
            Machine::Claude(claude::Client::new(
                "other-run".into(),
                Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                0,
            )),
            vec![],
        )
    };
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let mut runs = ProviderRuns::default();
    let handle = refusing(&temp);
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec!["blue.png".into()]),
        Box::new(|| Err(Error::Host("synthetic restart refused".into()))),
    )
    .unwrap();
    let message = steer.message_id().unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().conversation.get(message).unwrap().value["delivery"] == "failed"
    });
    // Round eight (Subagent 3): taken back in the save that tells the person,
    // not with a later checkpoint, so a Resume after a crash never asks it.
    assert_eq!(saved_for_recovery(&store)["directions"], json!([]));
    panel.save(&mut store, 13).unwrap();
    assert_eq!(saved_for_recovery(&store)["directions"], json!([]));
    let next = runs.continued_request("run", "Keep it short").unwrap();
    assert!(!next.contains("Make it blue"), "{next}");
    // Round seven: its message reads as not delivered, and the host is told,
    // to take it back from its own copies of the request.
    let session = panel.session("t").unwrap();
    assert_eq!(
        session.conversation.get(message).unwrap().value["delivery"],
        "failed"
    );
    assert_eq!(
        runs.take_settled_directions(),
        vec![SettledDirections {
            run: "run".into(),
            forgotten: vec![steer.id],
            restarted: false,
        }]
    );
    // Refused, then carried by the restart.
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    admit_for_recovery(&mut panel, &temp);
    let mut runs = ProviderRuns::default();
    let handle = refusing(&temp);
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Make it blue", 11, false);
    let steer = panel.submit("t", "run", "direction", 12).unwrap();
    let restarted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let called = restarted.clone();
    let restart_spec = spec(&temp, "idle");
    runs.steer(
        &mut panel,
        &mut store,
        &steer,
        12,
        Told::words("Make it blue", vec!["blue.png".into()]),
        Box::new(move || {
            called.store(true, Ordering::SeqCst);
            Ok(transport::spawn(
                restart_spec,
                Machine::Claude(claude::Client::new(
                    "run".into(),
                    Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                    0,
                )),
                vec![],
            ))
        }),
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while !restarted.load(Ordering::SeqCst) && Instant::now() < end {
        runs.poll(&mut panel, &mut store, 13, 256).unwrap();
        thread::sleep(Duration::from_millis(2));
    }
    assert!(restarted.load(Ordering::SeqCst));
    panel.save(&mut store, 14).unwrap();
    assert_eq!(
        saved_for_recovery(&store)["directions"],
        json!([{"words":"Make it blue","images":["blue.png"],"message":steer.message_id()}])
    );
    let next = runs.continued_request("run", "Keep it short").unwrap();
    assert!(next.contains("Make it blue\n\nKeep it short"), "{next}");
    // Round eight: the restart begins a turn of its own for the host.
    assert_eq!(
        runs.take_settled_directions(),
        vec![SettledDirections {
            run: "run".into(),
            forgotten: vec![],
            restarted: true,
        }]
    );
}

/// Subagent 3, round seven: the run refused one host direction and took
/// the next live, and only a refusal that came back last restarted it, so
/// the first was neither asked nor reported. Once nothing is in flight, a
/// refused direction restarts the run with the newest one, which carries
/// every direction before it; if that restart fails, the person is told to
/// send the refused one again, and only that one.
#[test]
fn a_refused_direction_is_carried_by_the_restart_a_later_one_makes() {
    let words = |text: &str| Told::words(text, vec![]);
    let kept = |effect: &Effect, text: &str| {
        let mut kept = json!(words(text));
        kept["message"] = json!(effect.message_id());
        kept
    };
    let directed = |panel: &mut Panel, text: &str, at: u64| {
        panel.draft_mut("t").unwrap().insert_text(text, at, false);
        panel.submit("t", "run", "direction", at).unwrap()
    };
    let answer = |actions: &std::sync::mpsc::Receiver<transport::Queued>, accept: bool| {
        let (action, reply) = actions.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(action, pm_agents::transport::Action::Steer { .. }));
        reply.unwrap().send(accept).unwrap();
    };
    for restarts in [true, false] {
        let temp = Temp::new();
        let (mut store, mut panel, effect) = setup();
        admit_for_recovery(&mut panel, &temp);
        let (handle, actions, _events) = transport::worker(Surface::Compatible);
        let (next, _next_actions, _next_events) = transport::worker(Surface::Compatible);
        let mut runs = ProviderRuns::default();
        runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
            .unwrap();
        let blue = directed(&mut panel, "Make it blue", 11);
        let short = directed(&mut panel, "Keep it short", 12);
        let launched = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (first, second) = (launched.clone(), launched.clone());
        assert!(
            !runs
                .steer(
                    &mut panel,
                    &mut store,
                    &blue,
                    13,
                    words("Make it blue"),
                    Box::new(move || {
                        first.fetch_add(1, Ordering::SeqCst);
                        Err(Error::Host("an older restart".into()))
                    }),
                )
                .unwrap()
        );
        assert!(
            !runs
                .steer(
                    &mut panel,
                    &mut store,
                    &short,
                    13,
                    words("Keep it short"),
                    Box::new(move || {
                        second.fetch_add(10, Ordering::SeqCst);
                        if restarts {
                            Ok(next)
                        } else {
                            Err(Error::Host("synthetic restart refused".into()))
                        }
                    }),
                )
                .unwrap()
        );
        answer(&actions, false);
        answer(&actions, true);
        let end = Instant::now() + Duration::from_secs(3);
        while launched.load(Ordering::SeqCst) == 0 && Instant::now() < end {
            runs.poll(&mut panel, &mut store, 14, 256).unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            launched.load(Ordering::SeqCst),
            10,
            "the newest restart, once"
        );
        panel.save(&mut store, 15).unwrap();
        let delivery = |effect: &Effect| {
            panel
                .session("t")
                .unwrap()
                .conversation
                .get(effect.message_id().unwrap())
                .unwrap()
                .value
                .get("delivery")
                .cloned()
        };
        let next = runs.continued_request("run", "Then export").unwrap();
        let rows = format!("{:?}", panel.session("t").unwrap().trace.rows);
        if restarts {
            assert!(
                next.contains("Make it blue\n\nKeep it short\n\nThen export"),
                "{next}"
            );
            assert_eq!(
                saved_for_recovery(&store)["directions"],
                json!([kept(&blue, "Make it blue"), kept(&short, "Keep it short")])
            );
            assert_eq!(delivery(&blue), None);
            assert_eq!(
                runs.take_settled_directions(),
                vec![SettledDirections {
                    run: "run".into(),
                    forgotten: vec![],
                    restarted: true,
                }]
            );
            assert!(!rows.contains("could not be delivered"), "{rows}");
        } else {
            assert!(next.contains("Keep it short\n\nThen export"), "{next}");
            assert!(!next.contains("Make it blue"), "{next}");
            assert_eq!(
                saved_for_recovery(&store)["directions"],
                json!([kept(&short, "Keep it short")])
            );
            assert_eq!(delivery(&blue), Some(json!("failed")));
            assert_eq!(delivery(&short), None);
            assert_eq!(
                runs.take_settled_directions(),
                vec![SettledDirections {
                    run: "run".into(),
                    forgotten: vec![blue.id],
                    restarted: false,
                }]
            );
            // Round eight: the host's copies go back to before the batch, so
            // the one the run took is asked with what it took live.
            assert_eq!(
                runs.live_directions("run"),
                vec![(words("Keep it short").prompt(), vec![])]
            );
            assert!(!rows.contains("could not be delivered"), "{rows}");
        }
    }
}

#[test]
fn composer_direction_on_nonlive_codex_queues_until_a_new_turn_without_a_second_bubble() {
    let temp = Temp::new();
    let (mut store, mut panel, first) = setup();
    let mut runs = ProviderRuns::default();
    let handle = transport::spawn(
        spec(&temp, "idle"),
        Machine::CodexExec {
            client: pm_agents::codex_exec::Client::new(
                "run".into(),
                Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                0,
            ),
            output: temp.0.join("result"),
        },
        vec![],
    );
    runs.start(&mut panel, &mut store, &first, 10, || Ok(handle))
        .unwrap();
    assert!(!runs.live_steerable("run"));
    let direction = panel
        .send_message("t", "Follow up", &[], "run", "direction", 11)
        .unwrap();
    runs.steer_live(&mut panel, &mut store, &direction, 12, Told::words("Follow up", vec![]))
        .unwrap();
    let message = direction.message_id().unwrap();
    let session = panel.session("t").unwrap();
    assert_eq!(session.run.as_ref().unwrap().id, "run");
    assert_eq!(
        session.conversation.get(message).unwrap().value["delivery"],
        "queued"
    );
    assert!(panel.queued_thread_with(|_| true).is_none());
    panel
        .receive(
            "t",
            "run",
            1,
            pm_panel_agentpanel::model::Update::Complete {
                text: "Original reply".into(),
                error: false,
                cancelled: false,
            },
            13,
        )
        .unwrap();
    panel
        .draft_mut("t")
        .unwrap()
        .insert_text("Unsent", 14, false);
    let next = panel
        .submit_queued("t", "next", "next-request", 15)
        .unwrap();
    assert_eq!(next.message_id(), Some(message));
    assert!(
        matches!(next.kind, pm_panel_agentpanel::model::EffectKind::Send {
        steer: false, ref text, ..
    } if text == "Follow up")
    );
    let session = panel.session("t").unwrap();
    assert_eq!(session.draft.text(), "Unsent");
    assert_eq!(session.conversation.last().unwrap().id, message);
    assert_eq!(
        session
            .conversation
            .values()
            .filter(|row| row["text"] == "Follow up")
            .count(),
        1
    );
    assert!(!session.has_queued_messages());
}

#[test]
fn rejected_live_direction_stays_queued_in_original_order() {
    let temp = Temp::new();
    let (mut store, mut panel, first) = setup();
    let mut runs = ProviderRuns::default();
    let peer_with_wrong_run = transport::spawn(
        spec(&temp, "idle"),
        Machine::Claude(claude::Client::new(
            "other-run".into(),
            Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
            0,
        )),
        vec![],
    );
    runs.start(&mut panel, &mut store, &first, 10, || {
        Ok(peer_with_wrong_run)
    })
    .unwrap();
    assert!(runs.live_steerable("run"));
    let mut direction = panel
        .send_message("t", "First direction", &[], "run", "direction", 11)
        .unwrap();
    panel.track_live_direction(&mut direction).unwrap();
    runs.steer_live(
        &mut panel,
        &mut store,
        &direction,
        12,
        Told::words("First direction", vec![]),
    )
    .unwrap();
    let second = panel.queue_text("t", "Second direction", 13).unwrap();
    panel.save(&mut store, 13).unwrap();
    let first_message = direction.message_id().unwrap();
    drain(&mut runs, &mut panel, &mut store, |panel| {
        panel
            .session("t")
            .unwrap()
            .conversation
            .get(first_message)
            .unwrap()
            .value["delivery"]
            == "queued"
    });
    panel
        .receive(
            "t",
            "run",
            1,
            pm_panel_agentpanel::model::Update::Complete {
                text: String::new(),
                error: false,
                cancelled: false,
            },
            14,
        )
        .unwrap();
    let next = panel
        .submit_queued("t", "next", "next-request", 15)
        .unwrap();
    assert_eq!(next.message_id(), Some(first_message));
    assert_ne!(next.message_id(), second.message_id());
}

/// The queue above the composer, through the panel's own actions: order,
/// an edit saved in place (Return in the composer), removal, the queue held
/// while an edit is open, then one turn per message, in order.
#[test]
fn queue_keeps_order_edits_in_place_removes_and_drains_in_order() {
    let (_store, mut panel, _first) = setup();
    let catalogs = |_| Default::default();
    let act = |panel: &mut Panel, action: Value, now: u64| {
        pm_panel_agentpanel::v4::dispatch(
            panel,
            "t",
            &action,
            pm_panel_agentpanel::v4::Context {
                run: "run",
                request: "request",
                new_thread: "unused",
                now,
                popover_open: false,
                catalogs: &catalogs,
            },
        )
    };
    let queue = |panel: &mut Panel, text: &str, now| {
        panel
            .queue_text("t", text, now)
            .unwrap()
            .message_id()
            .unwrap()
            .to_owned()
    };
    let (a, b, c) = (
        queue(&mut panel, "First", 11),
        queue(&mut panel, "Second", 12),
        queue(&mut panel, "Third", 13),
    );
    let listed = |panel: &Panel| {
        panel
            .session("t")
            .unwrap()
            .queued()
            .iter()
            .map(|q| {
                (
                    q["id"].as_str().unwrap().to_owned(),
                    q["text"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        listed(&panel)
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        [a.as_str(), b.as_str(), c.as_str()]
    );
    // Edit: its words go to the composer; it keeps its place.
    act(&mut panel, json!({"type":"queueEdit","id":b}), 14).unwrap();
    let session = panel.session("t").unwrap();
    assert_eq!(session.draft.text(), "Second");
    assert_eq!(session.queued()[1]["editing"], true);
    // Only one edit at a time: the composer's words are never thrown away.
    assert!(matches!(
        act(&mut panel, json!({"type":"queueEdit","id":c}), 14),
        Err(Error::Busy)
    ));
    // The turn ends while the edit is open: the queue waits for it.
    panel
        .receive(
            "t",
            "run",
            1,
            pm_panel_agentpanel::model::Update::Complete {
                text: "Done".into(),
                error: false,
                cancelled: false,
            },
            15,
        )
        .unwrap();
    assert!(panel.queued_thread_with(|_| true).is_none());
    // Return in the composer saves the edit in place, not a new message.
    panel
        .draft_mut("t")
        .unwrap()
        .set_text("Second, shorter", 16)
        .unwrap();
    assert!(matches!(
        act(&mut panel, json!({"type":"submit"}), 16),
        Ok(None)
    ));
    assert!(panel.session("t").unwrap().draft.text().is_empty());
    assert_eq!(
        listed(&panel),
        [
            (a.clone(), "First".into()),
            (b.clone(), "Second, shorter".into()),
            (c.clone(), "Third".into())
        ]
    );
    assert_eq!(panel.queued_thread_with(|_| true).as_deref(), Some("t"));
    // Remove takes it back from the conversation too.
    act(&mut panel, json!({"type":"queueRemove","id":a}), 17).unwrap();
    assert!(panel.session("t").unwrap().conversation.get(&a).is_none());
    // One turn per message, in order, with the edited words.
    let next = panel.submit_queued("t", "next", "r2", 18).unwrap();
    assert_eq!(next.message_id(), Some(b.as_str()));
    assert!(
        matches!(next.kind, EffectKind::Send { steer: false, ref text, .. } if text == "Second, shorter")
    );
    assert_eq!(listed(&panel), [(c, "Third".into())]);
}

/// Send now on a queued message, with a turn running on a harness that reads
/// a word mid-turn (Claude Code): it reaches that same run, which answers it.
#[test]
fn queued_send_now_steers_a_live_turn() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || {
        Ok(peer(&temp, "claude-tool-steer"))
    })
    .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t")
            .unwrap()
            .trace
            .rows
            .values()
            .any(|row| row["kind"] == "tool")
    });
    let queued = panel.queue_text("t", "Make it blue", 11).unwrap();
    let message = queued.message_id().unwrap().to_owned();
    assert!(runs.live_steerable("run"));
    assert!(!runs.restarts_to_steer("run"));
    let mut now = panel
        .send_queued_now("t", &message, "run", "direction", 12)
        .unwrap();
    assert!(matches!(now.kind, EffectKind::Send { steer: true, .. }));
    assert!(panel.session("t").unwrap().queued().is_empty());
    panel.track_live_direction(&mut now).unwrap();
    let row = &panel.session("t").unwrap().conversation.last().unwrap();
    assert_eq!(row.id, message);
    assert_eq!(row.value["delivery"], "steering");
    assert_eq!(row.value["steering"], true);
    runs.steer_live(&mut panel, &mut store, &now, 12, Told::words("Make it blue", vec![]))
        .unwrap();
    drain(&mut runs, &mut panel, &mut store, |p| {
        p.session("t").unwrap().run.is_none()
    });
    let settled = runs.take_settled();
    assert_eq!(
        settled[0].1,
        RunResult::success("Blue answer".into(), Access::Editor)
    );
}

/// Send now where the harness can't take a word mid-turn (`codex exec`):
/// never a silent drop; the turn restarts with the original brief and it.
#[test]
fn queued_send_now_restarts_a_turn_that_cannot_be_steered_live() {
    let temp = Temp::new();
    let (mut store, mut panel, effect) = setup();
    let handle = transport::spawn(
        spec(&temp, "idle"),
        Machine::CodexExec {
            client: pm_agents::codex_exec::Client::new(
                "run".into(),
                Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap(),
                0,
            ),
            output: temp.0.join("result"),
        },
        vec![],
    );
    let mut runs = ProviderRuns::default();
    runs.start(&mut panel, &mut store, &effect, 10, || Ok(handle))
        .unwrap();
    let message = panel
        .queue_text("t", "Make it blue", 11)
        .unwrap()
        .message_id()
        .unwrap()
        .to_owned();
    assert!(!runs.live_steerable("run"));
    assert!(runs.restarts_to_steer("run"));
    let now = panel
        .send_queued_now("t", &message, "run", "direction", 12)
        .unwrap();
    assert!(!now.live_or_queue());
    let prompt = runs.continued_request("run", "Make it blue").unwrap();
    assert!(prompt.contains("ORIGINAL REQUEST\nOriginal brief"));
    assert!(prompt.contains("NEW DIRECTION\nMake it blue"));
    let restarted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let called = restarted.clone();
    let restart_spec = spec(&temp, "idle");
    runs.steer(
        &mut panel,
        &mut store,
        &now,
        12,
        Told::words("Make it blue", vec![]),
        Box::new(move || {
            called.store(true, Ordering::SeqCst);
            Ok(transport::spawn(
                restart_spec,
                Machine::Claude(claude::Client::new(
                    "run".into(),
                    Authority::new(Access::Editor, ApprovalMode::Auto, false).unwrap(),
                    0,
                )),
                vec![],
            ))
        }),
    )
    .unwrap();
    assert!(restarted.load(Ordering::SeqCst));
    let session = panel.session("t").unwrap();
    assert!(session.queued().is_empty());
    assert_eq!(session.conversation.last().unwrap().id, message);
    assert_eq!(session.conversation.last().unwrap().value["steering"], true);
}

/// The toolbar's step is whole: the call in flight, else a finished thought
/// sentence; never the words of a thought still arriving.
#[test]
fn the_live_step_is_the_call_in_flight_or_a_finished_sentence() {
    let (_store, mut panel, _first) = setup();
    let event = |panel: &mut Panel, sequence, value: Value| {
        panel
            .receive(
                "t",
                "run",
                sequence,
                pm_panel_agentpanel::model::Update::Trace(value),
                20,
            )
            .unwrap();
    };
    let step = |panel: &Panel| panel.session("t").unwrap().live_step();
    event(
        &mut panel,
        1,
        json!({"kind":"thought","text":"Reading the project to"}),
    );
    assert_eq!(step(&panel), "");
    event(
        &mut panel,
        2,
        json!({"kind":"thought","text":" see what it uses. Then"}),
    );
    assert_eq!(step(&panel), "Reading the project to see what it uses.");
    event(
        &mut panel,
        3,
        json!({"kind":"tool-start","itemId":"c","toolName":"bash","label":"Run","detail":"bun test titles"}),
    );
    assert_eq!(step(&panel), "Running bun test titles");
    event(
        &mut panel,
        4,
        json!({"kind":"tool-end","itemId":"c","isError":false}),
    );
    assert_eq!(step(&panel), "Reading the project to see what it uses.");
    // Codex also reports each reasoning delta as progress (v1's callback):
    // the tail of the thought streaming in never becomes the step; a host's
    // own progress line does.
    let progress = |panel: &mut Panel, sequence, text: &str| {
        panel
            .receive(
                "t",
                "run",
                sequence,
                pm_panel_agentpanel::model::Update::Progress(text.into()),
                20,
            )
            .unwrap();
    };
    event(&mut panel, 5, json!({"kind":"thought","text":"Now the"}));
    progress(&mut panel, 6, "Now the");
    event(&mut panel, 7, json!({"kind":"thought","text":" fades"}));
    progress(&mut panel, 8, "fades");
    assert!(!step(&panel).contains("fades"), "{}", step(&panel));
    progress(&mut panel, 9, "Connection interrupted. Reconnecting…");
    assert_eq!(step(&panel), "Connection interrupted. Reconnecting…");
}

#[test]
fn the_live_step_is_never_a_line_without_words() {
    let (_store, mut panel, _first) = setup();
    let mut sequence = 0;
    let mut send = |panel: &mut Panel, update: pm_panel_agentpanel::model::Update| {
        sequence += 1;
        panel.receive("t", "run", sequence, update, 20).unwrap();
    };
    use pm_panel_agentpanel::model::Update::{Progress, Trace};
    let step = |panel: &Panel| panel.session("t").unwrap().live_step();
    // A thought that is only dots, then a whole sentence after them.
    send(&mut panel, Trace(json!({"kind":"thought","text":"... "})));
    assert_eq!(step(&panel), "");
    send(&mut panel, Trace(json!({"kind":"thought","text":"Cutting the four pauses. Then"})));
    assert_eq!(step(&panel), "Cutting the four pauses.");
    // The thought moves on: its newest whole sentence is the step.
    send(&mut panel, Trace(json!({"kind":"thought","text":" checking the gaps... Then"})));
    assert_eq!(step(&panel), "Then checking the gaps...");
    // A progress line with no word in it never stands as the step.
    send(&mut panel, Progress("…".into()));
    assert_eq!(step(&panel), "Then checking the gaps...");
    // A tool whose label and detail say nothing falls through too.
    send(&mut panel, Trace(json!({"kind":"tool-start","itemId":"x","toolName":"t","label":"…"})));
    assert_eq!(step(&panel), "Then checking the gaps...");
    send(&mut panel, Trace(json!({"kind":"tool-end","itemId":"x","isError":false})));
    // A thought that opens with a bold heading names its step.
    send(&mut panel, Trace(json!({"kind":"tool-start","itemId":"y","toolName":"bash","label":"Run","detail":"ls"})));
    send(&mut panel, Trace(json!({"kind":"tool-end","itemId":"y","isError":false})));
    send(&mut panel, Trace(json!({"kind":"thought","text":"**Reading the transcript**\n\nI will look for"})));
    assert_eq!(step(&panel), "Reading the transcript");
}
/// One rule for a reply's fragments, before Stop and after it: none of them is
/// a receipt of its own, however many the provider still sends.
#[test]
fn fragments_sent_after_stop_are_not_kept_one_by_one() {
    let (mut store, mut panel, _) = setup();
    panel.save(&mut store, 10).unwrap();
    let mut client = codex::Client::default();
    let mut sequence = 0;
    let mut publish = |panel: &mut Panel, effects: pm_agents::Effects| {
        for event in effects.events {
            let receipt = Receipt {
                source: "run".into(),
                sequence,
                event,
            };
            sequence += 1;
            panel.provider_event(&mut store, "t", &receipt, 11).unwrap();
        }
    };
    let run = codex::Run {
        id: "run".into(),
        cwd: "/workspace/agent".into(),
        prompt: "Original brief".into(),
        model: None,
        reasoning_effort: None,
        schema: None,
        image_paths: vec![],
        config: json!({"mcp_servers":{}}),
        resume_thread: None,
        fresh_prompt: None,
        project: None,
        automated: false,
    };
    publish(&mut panel, client.run(run, 0).unwrap());
    for answer in [
        json!({"id":1,"result":{}}),
        json!({"id":2,"result":{"thread":{"id":"c"}}}),
        json!({"id":3,"result":{"turn":{"id":"u"}}}),
    ] {
        publish(&mut panel, client.receive(answer, 0));
    }
    let mut stream = |panel: &mut Panel, client: &mut codex::Client| {
        for method in [
            "item/agentMessage/delta",
            "item/reasoning/textDelta",
            "item/reasoning/summaryTextDelta",
        ] {
            for _ in 0..20 {
                let delta = json!({"method":method,"params":{"threadId":"c","turnId":"u","itemId":"m","delta":"token "}});
                publish(panel, client.receive(delta, 1));
            }
        }
    };
    let receipts = |panel: &Panel| {
        panel.raw_archive()["threads"][0]["nativeRunEvents"]
            .as_array()
            .unwrap()
            .clone()
    };
    stream(&mut panel, &mut client);
    let before = receipts(&panel);
    let stop = client.cancel("run", 2).unwrap();
    let interrupt = stop.outgoing[0]["id"].clone();
    stream(&mut panel, &mut client);
    assert_eq!(receipts(&panel), before);
    let settled = client.receive(json!({"id":interrupt,"result":{}}), 3);
    assert!(matches!(settled.events[..], [Event::Completed { .. }]));
    publish(&mut panel, settled);
    assert_eq!(receipts(&panel).len(), before.len() + 1);
    assert!(panel.session("t").unwrap().run.is_none());
}
