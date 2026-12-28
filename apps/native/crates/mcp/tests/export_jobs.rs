use pm_mcp::{
    Automation, McpSession, Result,
    export_jobs::{ExportJobs, Progress},
    services::{ExportChild, VideoExportRequest},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::Duration,
};
#[derive(Default)]
struct Gate(Mutex<bool>, Condvar);
impl Gate {
    fn release(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all()
    }
    fn wait(&self) {
        drop(self.1.wait_while(self.0.lock().unwrap(), |v| !*v).unwrap());
    }
}
struct Child {
    gate: Gate,
    progress_gate: Gate,
    progress_started: Mutex<Option<mpsc::Sender<()>>>,
    progress: bool,
    calls: Mutex<Vec<VideoExportRequest>>,
}
impl Child {
    fn new(progress: bool) -> Self {
        let progress_gate = Gate::default();
        progress_gate.release();
        Self {
            gate: Gate::default(),
            progress_gate,
            progress_started: Mutex::new(None),
            progress,
            calls: Mutex::new(vec![]),
        }
    }
}
impl ExportChild for Child {
    fn video(&self, r: &VideoExportRequest) -> Result<pm_mcp::services::VideoDelivered> {
        self.calls.lock().unwrap().push(r.clone());
        self.gate.wait();
        fs::create_dir_all(&r.directory)?;
        let path = r.directory.join("synthetic-export.bin");
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        out.write_all(b"Synthetic worker output; not a video conformance witness")?;
        // What the file is (w244): its codec and length, for the result's
        // size and data rate.
        Ok(pm_mcp::services::VideoDelivered { codec: Some("H.264".into()), seconds: Some(2.), ..path.into() })
    }
    fn video_progress(&self, _: u64) -> Option<Progress> {
        if let Some(signal) = self.progress_started.lock().unwrap().take() {
            signal.send(()).unwrap();
        }
        self.progress_gate.wait();
        self.progress.then_some(Progress {
            frames: 10,
            total: Some(20),
            encoder: Some("synthetic".into()),
            seconds: 2.0,
        })
    }
}
struct Fixture {
    root: PathBuf,
    host: Arc<Mutex<Automation>>,
    child: Arc<Child>,
}
impl Fixture {
    fn new(progress: bool) -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-export-job"));
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut host = Automation::new(root.join("profile"), root.join("exports")).unwrap();
        host.create_project(&json!({"name":"Synthetic job"}))
            .unwrap();
        let child = Arc::new(Child::new(progress));
        host.export_child = child.clone();
        host.export_jobs = Arc::new(ExportJobs::with_limits(
            Duration::ZERO,
            Duration::from_secs(12 * 60 * 60),
        ));
        Self {
            root,
            host: Arc::new(Mutex::new(host)),
            child,
        }
    }
    fn session(&self) -> McpSession {
        let mut s = McpSession::new(self.host.clone());
        s.dispatch("start_session", &json!({"prompt":"Synthetic export job"}))
            .unwrap();
        s
    }
    fn drain(&self) {
        self.child.gate.release();
        let jobs = self.host.lock().unwrap().export_jobs.clone();
        jobs.drain(Duration::from_secs(5)).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.child.gate.release();
        self.child.progress_gate.release();
        if let Ok(host) = self.host.lock() {
            let _ = host.export_jobs.drain(Duration::from_secs(5));
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn oracle(input: Value) -> Value {
    let mut child = Command::new("node")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/export-job-pairs.mjs"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn running_progress_shape_and_missing_progress_match_main_then_result_is_once() {
    for progress in [false, true] {
        let f = Fixture::new(progress);
        let mut s = f.session();
        let running = s.dispatch("export_video", &json!({})).unwrap();
        let id = running["jobId"].as_str().unwrap();
        let expected = oracle(
            json!({"jobId":id,"arguments":{"jobId":id},"progress":if progress{json!({"frames":10,"total":20,"encoder":"synthetic","seconds":2})}else{Value::Null}}),
        );
        let expected: Value =
            serde_json::from_str(expected["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(running, expected);
        f.drain();
        let result = s.dispatch("export_video", &json!({"jobId":id})).unwrap();
        assert!(PathBuf::from(result["path"].as_str().unwrap()).is_file());
        // The result says what the file is: codec, size and data rate.
        assert_eq!((result["codec"].as_str(), result["bytes"].as_u64(), result["seconds"].as_f64()), (Some("H.264"), Some(56), Some(2.)), "{result}");
        assert_eq!(result["bitrateMbps"].as_f64(), Some(0.), "{result}");
        assert_eq!(
            s.dispatch("export_video", &json!({"jobId":id}))
                .unwrap_err()
                .message,
            "Unknown export job. A finished job is reported once; check the export folder."
        );
        assert_eq!(f.child.calls.lock().unwrap().len(), 1);
    }
}
#[test]
fn resume_argument_errors_and_second_export_refusal_match_main() {
    let f = Fixture::new(false);
    let mut s = f.session();
    let running = s.dispatch("export_video", &json!({})).unwrap();
    let id = running["jobId"].as_str().unwrap();
    for args in [
        json!({"jobId":1}),
        json!({"jobId":id,"format":"mp4"}),
        json!({"jobId":"missing"}),
        json!({"name":"Second"}),
    ] {
        let expected = oracle(json!({"jobId":id,"arguments":args}));
        assert_eq!(
            s.dispatch("export_video", &args).unwrap_err().message,
            expected["error"]
        );
    }
    f.drain();
    assert_eq!(f.child.calls.lock().unwrap().len(), 1);
}
#[test]
fn session_finish_does_not_cancel_an_owned_export() {
    let f = Fixture::new(false);
    let mut s = f.session();
    let running = s.dispatch("export_video", &json!({})).unwrap();
    s.dispatch("finish_session", &json!({"commit":false}))
        .unwrap();
    let mut next = f.session();
    assert_eq!(
        next.dispatch("export_video", &json!({"jobId":running["jobId"]}))
            .unwrap()["status"],
        "running"
    );
    f.drain();
    assert!(
        next.dispatch("export_video", &json!({"jobId":running["jobId"]}))
            .unwrap()["path"]
            .is_string()
    );
}
#[test]
fn waiting_releases_host_mutex_and_document_replacement_never_admits_old_job() {
    let f = Fixture::new(false);
    *f.child.progress_gate.0.lock().unwrap() = false;
    let (tx, rx) = mpsc::channel();
    *f.child.progress_started.lock().unwrap() = Some(tx);
    let shared = f.host.clone();
    let waiter = std::thread::spawn(move || {
        let mut s = McpSession::new(shared);
        s.dispatch("start_session", &json!({"prompt":"Waiting export"}))
            .unwrap();
        s.dispatch("export_video", &json!({}))
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    {
        let mut host = f
            .host
            .try_lock()
            .expect("MCP must release the kernel-host mutex before waiting/progress");
        host.create_project(&json!({"name":"Replacement"})).unwrap();
    }
    // Completion/draining must also proceed while the host's progress callback
    // is blocked; no internal result mutex may be held across that callback.
    f.child.gate.release();
    let jobs = f.host.lock().unwrap().export_jobs.clone();
    jobs.drain(Duration::from_secs(5)).unwrap();
    f.child.progress_gate.release();
    assert!(waiter.join().unwrap().is_err());
    let mut next = f.session();
    assert_eq!(
        next.dispatch("export_video", &json!({"jobId":"not-owner"}))
            .unwrap_err()
            .message,
        "Unknown export job. A finished job is reported once; check the export folder."
    );
    f.drain();
}
#[test]
fn a_job_of_another_project_says_so_and_is_neither_read_nor_cancelled() {
    let f = Fixture::new(false);
    let mut s = f.session();
    let running = s.dispatch("export_video", &json!({})).unwrap();
    let id = running["jobId"].as_str().unwrap();
    f.host
        .lock()
        .unwrap()
        .create_project(&json!({"name":"Other"}))
        .unwrap();
    let mut other = f.session();
    for (tool, args) in [
        ("export_status", json!({"jobId":id})),
        ("export_video", json!({"jobId":id})),
        ("task_cancel", json!({"taskId":id})),
    ] {
        assert_eq!(
            other.dispatch(tool, &args).unwrap_err().message,
            "This export job belongs to another project. Ask for it from a session in that project.",
            "{tool}"
        );
    }
    let cancel = f.child.calls.lock().unwrap()[0].cancel.clone();
    assert!(!cancel.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(
        other
            .dispatch("export_status", &json!({"jobId":"export-missing"}))
            .unwrap_err()
            .message,
        "Unknown export job. A finished job is reported once; check the export folder."
    );
    f.drain();
}
#[test]
fn deadline_error_keeps_pending_worker_visible_to_drain_without_claiming_cancellation() {
    let f = Fixture::new(false);
    f.host.lock().unwrap().export_jobs =
        Arc::new(ExportJobs::with_limits(Duration::ZERO, Duration::ZERO));
    let mut s = f.session();
    assert!(
        s.dispatch("export_video", &json!({}))
            .unwrap_err()
            .message
            .starts_with("Powermove timed out while running __mcp_export_video.")
    );
    let jobs = f.host.lock().unwrap().export_jobs.clone();
    assert!(jobs.drain(Duration::ZERO).is_err());
    f.drain();
    assert!(jobs.drain(Duration::ZERO).is_ok());
}
/// A size is custom only with scale "custom" and both dimensions, as the
/// catalogue says; anything else is refused, never exported at the
/// composition's size.
#[test]
fn an_output_size_takes_scale_custom_with_both_dimensions() {
    use pm_mcp::services::VideoOptions;
    for args in [
        json!({"width": 1280, "height": 720}),
        json!({"width": 1280}),
        json!({"height": 720}),
        json!({"scale": "custom", "width": 1280}),
        json!({"scale": "custom"}),
        json!({"scale": 1, "width": 1280, "height": 720}),
    ] {
        let refused = VideoOptions::parse(&args).map(|_| ()).unwrap_err();
        assert!(
            refused.message.contains("custom"),
            "{args}: {}",
            refused.message
        );
    }
    for args in [
        json!({"scale": "custom", "width": 1280, "height": 720}),
        json!({"scale": 0.5}),
        json!({}),
    ] {
        assert!(VideoOptions::parse(&args).is_ok(), "{args}");
    }
}
fn ask(f: &Fixture, options: Value, path: Option<PathBuf>) -> pm_mcp::extension_exports::Ask {
    let host = f.host.lock().unwrap();
    let project = host.active_project().unwrap();
    let document = host.view(&project).unwrap().document;
    pm_mcp::extension_exports::Ask { project, document, options, path, by: "Loops".into() }
}
/// An extension's exports: several started together line up in order, each
/// with the project as it was, at the place and in the format its path says.
#[test]
fn extension_exports_line_up_and_go_where_their_path_says() {
    use pm_mcp::extension_exports::{find, list, start};
    let f = Fixture::new(false);
    let folder = f.root.join("Desktop");
    fs::create_dir_all(&folder).unwrap();
    let first = start(&f.host, ask(&f, json!({"alpha": true, "layers": ["a"]}), Some(folder.join("Title.mov")))).unwrap();
    assert_eq!((first["name"].as_str(), first["format"].as_str(), first["by"].as_str()), (Some("Title"), Some("prores"), Some("Loops")));
    let second = start(&f.host, ask(&f, json!({"start": 1, "end": 2, "fps": 12}), Some(folder.join("Loop.gif")))).unwrap();
    let third = start(&f.host, ask(&f, json!({"format": "wav"}), Some(folder.clone()))).unwrap();
    assert_eq!(second["status"], "queued");
    let id = |job: &Value| job["jobId"].as_str().unwrap().to_owned();
    // Out of the line before its turn: it never renders.
    assert_eq!(find(&f.host, &id(&third)).unwrap().cancel().unwrap()["status"], "cancelling");
    f.child.gate.release();
    // The synthetic child writes one name: a second in the same folder fails
    // there, which is not what this checks.
    f.drain();
    assert_eq!(find(&f.host, &id(&first)).unwrap().status().unwrap()["status"], "done");
    assert_eq!(find(&f.host, &id(&third)).unwrap().status().unwrap()["status"], "cancelled");
    let calls = f.child.calls.lock().unwrap();
    assert_eq!(calls.len(), 2, "the cancelled one was never drawn");
    assert_eq!(calls[0].options.layers, ["a"]);
    assert!(calls[0].options.alpha && calls[0].directory == folder && calls[0].by == "Loops");
    assert_eq!((calls[1].options.format.as_str(), calls[1].options.span), ("gif", Some((1., 2.))));
    let project = f.host.lock().unwrap().active_project().unwrap();
    let names: Vec<_> = list(&f.host, &project).unwrap().iter().map(|j| j["name"].clone()).collect();
    assert_eq!(names[..2], [json!("Title"), json!("Loop")]);
}
/// What can't be made is refused in words before anything starts.
#[test]
fn extension_exports_refuse_what_cannot_be_made() {
    use pm_mcp::extension_exports::start;
    let f = Fixture::new(false);
    let refused = |options: Value, path: Option<PathBuf>| start(&f.host, ask(&f, options, path)).unwrap_err().message;
    assert!(refused(json!({"format": "mp4"}), Some(f.root.join("Film.mov"))).contains("is not a mp4 file"));
    assert!(refused(json!({"alpha": true}), None).contains("ProRes"));
    assert!(refused(json!({"start": 3, "end": 1}), None).contains("end after start"));
    assert!(refused(json!({"start": 3}), None).contains("both start and end"));
    assert!(refused(json!({"format": "png", "start": 0, "end": 1}), None).contains("at, not start"));
    assert!(refused(json!({"format": "srt"}), None).contains("no captions"));
    assert!(refused(json!({"format": "tiff"}), None).contains("png-sequence"));
    assert!(refused(json!({}), Some("Film.mov".into())).contains("absolute"));
    assert!(f.child.calls.lock().unwrap().is_empty());
}
/// The project itself is written at once, and never over another file.
#[test]
fn extension_exports_write_a_project_file_beside_the_one_there() {
    use pm_mcp::extension_exports::start;
    let f = Fixture::new(false);
    let path = f.root.join("Desktop/Film.pmv");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "someone's project").unwrap();
    let done = start(&f.host, ask(&f, json!({"replace": true}), Some(path.clone()))).unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["path"], json!(path.with_file_name("Film 2.pmv")));
    assert!(done["bytes"].as_u64().unwrap() > 0);
    assert_eq!(fs::read_to_string(&path).unwrap(), "someone's project");
}
