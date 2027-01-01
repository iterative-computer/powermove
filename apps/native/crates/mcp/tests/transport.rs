use pm_mcp::{
    Result,
    transport::{LoopbackServer, ToolConnection},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

struct Connection;
/// Each client is told once what it needs: a run Powermove launched nothing
/// (its prompt has it), Codex also the call it can't see.
#[test]
fn each_client_is_told_only_what_it_does_not_have() {
    use pm_mcp::transport::client_instructions;
    let shared = pm_agents::AGENT_INSTRUCTIONS;
    assert_eq!(client_instructions(true, Some("claude-code")), None);
    assert_eq!(client_instructions(false, None).as_deref(), Some(shared));
    assert_eq!(client_instructions(false, Some("claude-code")).as_deref(), Some(shared));
    let codex = client_instructions(false, Some("codex-mcp-client")).unwrap();
    assert!(codex.starts_with(shared) && codex.contains("tools.mcp__powermove__run_script("));
    assert!(codex.contains(pm_agents::AGENT_CALLS));
    // Claude Code shows a model the first 4 KB of a server's instructions.
    assert!(shared.len() < 4_000, "{}", shared.len());
}
impl ToolConnection for Connection {
    fn list(&mut self) -> Result<Value> {
        Ok(json!([]))
    }
    fn invoke(&mut self, _: &str, _: Value) -> Result<Value> {
        Ok(json!({}))
    }
    fn disconnect(&mut self) -> Result<()> {
        Ok(())
    }
}

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("pm-mcp-stale-test"));
        fs::create_dir_all(root.join("mcp")).unwrap();
        // macOS temp roots can include system-owned symlinks.
        Self(root.canonicalize().unwrap())
    }
    fn descriptor(&self) -> PathBuf {
        self.0.join("mcp/connection.json")
    }
    fn write(&self, bytes: &[u8]) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.descriptor())
            .unwrap();
        file.write_all(bytes).unwrap();
    }
    fn archives(&self) -> Vec<PathBuf> {
        fs::read_dir(self.0.join("mcp"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("connection.stale-")
            })
            .collect()
    }
    fn start(&self) -> Result<LoopbackServer> {
        LoopbackServer::start_with(&self.0, || Connection)
    }
    fn assert_recovered(&self, original: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        let mut server = self.start().unwrap();
        let archives = self.archives();
        assert_eq!(archives.len(), 1);
        assert_eq!(fs::read(&archives[0]).unwrap(), original);
        assert_eq!(
            fs::metadata(&archives[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let current: Value = serde_json::from_slice(&fs::read(self.descriptor()).unwrap()).unwrap();
        assert_eq!(current["pid"], std::process::id());
        assert_ne!(fs::read(self.descriptor()).unwrap(), original);
        server.shutdown();
        assert!(!self.descriptor().exists());
        assert_eq!(fs::read(&archives[0]).unwrap(), original);
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn descriptor(pid: u32, port: u16) -> Vec<u8> {
    serde_json::to_vec(&json!({"version":1,"instanceId":"synthetic-old-instance",
        "pid":pid,"port":port,"token":"0".repeat(64)}))
    .unwrap()
}
fn exited_pid() -> u32 {
    let mut child = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
    let pid = child.id();
    assert!(child.wait().unwrap().success());
    pid
}

#[test]
fn stale_pid_is_archived_even_when_port_is_listening() {
    let profile = Profile::new();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let original = descriptor(exited_pid(), listener.local_addr().unwrap().port());
    profile.write(&original);
    profile.assert_recovered(&original);
}

#[test]
fn live_current_pid_and_listening_port_are_preserved() {
    let profile = Profile::new();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let original = descriptor(std::process::id(), listener.local_addr().unwrap().port());
    profile.write(&original);
    let error = profile.start().err().expect("a live owner must be refused");
    assert!(error.message.contains("MCP descriptor already exists"));
    assert_eq!(fs::read(profile.descriptor()).unwrap(), original);
    assert!(profile.archives().is_empty());
}

#[test]
fn refused_port_is_archived_even_when_pid_is_alive() {
    let profile = Profile::new();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let original = descriptor(std::process::id(), listener.local_addr().unwrap().port());
    drop(listener);
    profile.write(&original);
    profile.assert_recovered(&original);
}

#[test]
fn headless_startup_cleans_dead_pid_or_refused_socket_before_selecting_proxy() {
    for dead_pid in [true, false] {
        let profile = Profile::new();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let original = descriptor(
            if dead_pid {
                exited_pid()
            } else {
                std::process::id()
            },
            port,
        );
        if !dead_pid {
            drop(listener);
        }
        profile.write(&original);
        assert!(!pm_mcp::transport::has_running_host(&profile.0).unwrap());
        assert!(!profile.descriptor().exists());
        assert_eq!(fs::read(&profile.archives()[0]).unwrap(), original);
        profile.start().unwrap().shutdown();
    }
}

#[test]
fn headless_startup_preserves_a_live_host_and_accepts_a_fresh_profile() {
    let profile = Profile::new();
    assert!(!pm_mcp::transport::has_running_host(&profile.0).unwrap());
    let mut server = profile.start().unwrap();
    let original = fs::read(profile.descriptor()).unwrap();
    assert!(pm_mcp::transport::has_running_host(&profile.0).unwrap());
    assert_eq!(fs::read(profile.descriptor()).unwrap(), original);
    assert!(profile.archives().is_empty());
    server.shutdown();
    fs::remove_dir_all(profile.0.join("mcp")).unwrap();
    assert!(!pm_mcp::transport::has_running_host(&profile.0).unwrap());
}

#[test]
fn corrupt_json_is_archived_byte_for_byte() {
    let profile = Profile::new();
    let original = b"{torn synthetic descriptor\xff";
    profile.write(original);
    profile.assert_recovered(original);
}

#[test]
fn unusable_json_shapes_are_archived_without_resetting_the_profile() {
    for original in [b"null".as_slice(), b"{}", b"{\"pid\":-1,\"port\":65536}"] {
        let profile = Profile::new();
        let sentinel = profile.0.join("synthetic-user-data");
        fs::write(&sentinel, b"preserve synthetic data").unwrap();
        profile.write(original);
        profile.assert_recovered(original);
        assert_eq!(fs::read(sentinel).unwrap(), b"preserve synthetic data");
    }
}

#[test]
fn invalid_pid_never_probes_a_process_group_or_evicts_a_listening_host() {
    let profile = Profile::new();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for pid in [json!(0), json!(-1), json!(u64::MAX), json!("invalid")] {
        let original =
            serde_json::to_vec(&json!({"pid":pid,"port":listener.local_addr().unwrap().port()}))
                .unwrap();
        profile.write(&original);
        assert!(profile.start().is_err());
        assert_eq!(fs::read(profile.descriptor()).unwrap(), original);
        assert!(profile.archives().is_empty());
    }
}

#[test]
fn live_pid_with_invalid_port_is_preserved() {
    let profile = Profile::new();
    for port in [json!(0), json!(65536), Value::Null] {
        let original = serde_json::to_vec(&json!({"pid":std::process::id(),"port":port})).unwrap();
        profile.write(&original);
        assert!(profile.start().is_err());
        assert_eq!(fs::read(profile.descriptor()).unwrap(), original);
        assert!(profile.archives().is_empty());
    }
}

#[test]
fn repeated_corrupt_recovery_keeps_all_archives() {
    let profile = Profile::new();
    for original in [
        b"first torn record".as_slice(),
        b"second torn record".as_slice(),
    ] {
        profile.write(original);
        profile.start().unwrap().shutdown();
    }
    let mut contents: Vec<_> = profile
        .archives()
        .iter()
        .map(|p| fs::read(p).unwrap())
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        [
            b"first torn record".to_vec(),
            b"second torn record".to_vec()
        ]
    );
}

#[test]
fn concurrent_recovery_publishes_one_host_and_one_archive() {
    let profile = Profile::new();
    let original = b"torn synthetic descriptor";
    profile.write(original);
    let barrier = Arc::new(Barrier::new(8));
    let starters: Vec<_> = (0..8)
        .map(|_| {
            let barrier = barrier.clone();
            let root = profile.0.clone();
            std::thread::spawn(move || {
                barrier.wait();
                LoopbackServer::start_with(&root, || Connection)
            })
        })
        .collect();
    let servers: Vec<_> = starters
        .into_iter()
        .map(|s| s.join().unwrap())
        .filter_map(std::result::Result::ok)
        .collect();
    assert_eq!(servers.len(), 1);
    assert_eq!(profile.archives().len(), 1);
    assert_eq!(fs::read(&profile.archives()[0]).unwrap(), original);
    assert!(profile.descriptor().exists());
    drop(servers);
    assert!(!profile.descriptor().exists());
}

#[test]
fn running_stdio_proxy_reconnects_new_descriptor_without_replaying_or_inheriting_session() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
        sync::atomic::{AtomicUsize, Ordering},
    };
    struct Scoped {
        active: bool,
        calls: Arc<AtomicUsize>,
    }
    impl ToolConnection for Scoped {
        fn list(&mut self) -> Result<Value> {
            Ok(json!([]))
        }
        fn invoke(&mut self, name: &str, _: Value) -> Result<Value> {
            if name == "open_project" {
                return Ok(pm_mcp::success(json!({"projectId":"p"})));
            }
            if name == "start_session" {
                self.active = true;
                return Ok(pm_mcp::success(json!({"started":true})));
            }
            if !self.active {
                return Ok(pm_mcp::failure(pm_mcp::Error::invalid(
                    "Call start_session before using Powermove tools.",
                )));
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(pm_mcp::success(json!({"applied":true})))
        }
        fn disconnect(&mut self) -> Result<()> {
            self.active = false;
            Ok(())
        }
    }
    let profile = Profile::new();
    let first = Arc::new(AtomicUsize::new(0));
    let counter = first.clone();
    let mut server = LoopbackServer::start_with(&profile.0, move || Scoped {
        active: false,
        calls: counter.clone(),
    })
    .unwrap();
    let mut process = Command::new(env!("CARGO_BIN_EXE_powermove-mcp"))
        .arg("--profile")
        .arg(&profile.0)
        .arg("--powermove-mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    let mut output = BufReader::new(process.stdout.take().unwrap());
    let mut call = |id: u64, method: &str, name: &str| -> Value {
        let request =
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"name":name,"arguments":{}}});
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    };
    call(1, "initialize", "");
    assert_eq!(
        call(2, "tools/call", "start_session")["result"]["isError"],
        false
    );
    assert_eq!(call(3, "tools/call", "mutate")["result"]["isError"], false);
    server.shutdown();
    let failed = call(4, "tools/call", "mutate");
    assert_eq!(failed["result"]["isError"], true);
    assert!(
        failed["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("was not sent and changed nothing")
    );
    assert_eq!(first.load(Ordering::SeqCst), 1);
    let second = Arc::new(AtomicUsize::new(0));
    let counter = second.clone();
    let mut replacement = LoopbackServer::start_with(&profile.0, move || Scoped {
        active: false,
        calls: counter.clone(),
    })
    .unwrap();
    assert_eq!(call(8, "tools/call", "mutate")["result"]["isError"], true);
    assert_eq!(second.load(Ordering::SeqCst), 0);
    assert_eq!(call(9, "tools/call", "open_project")["result"]["isError"], false);
    let fresh = call(5, "tools/call", "mutate");
    assert_eq!(
        fresh["result"]["content"][0]["text"],
        "Call start_session before using Powermove tools."
    );
    assert_eq!(second.load(Ordering::SeqCst), 0);
    call(6, "tools/call", "start_session");
    assert_eq!(call(7, "tools/call", "mutate")["result"]["isError"], false);
    assert_eq!(second.load(Ordering::SeqCst), 1);
    drop(input);
    assert!(process.wait().unwrap().success());
    replacement.shutdown();
}

/// The eval host's bridge: a socket in the profile's mcp folder, which the
/// replay sandbox allows, reached by the same proxy Codex and Claude Code run.
#[test]
fn unix_bridge_serves_the_stock_proxy_and_removes_its_socket() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
    };
    struct Named;
    impl ToolConnection for Named {
        fn list(&mut self) -> Result<Value> {
            Ok(json!([{"name":"probe"}]))
        }
        fn invoke(&mut self, name: &str, _: Value) -> Result<Value> {
            Ok(pm_mcp::success(json!({"called":name})))
        }
        fn disconnect(&mut self) -> Result<()> {
            Ok(())
        }
    }
    let profile = Profile::new();
    let mut server = LoopbackServer::start_unix_with(&profile.0, || Named).unwrap();
    let published: Value =
        serde_json::from_slice(&fs::read(profile.descriptor()).unwrap()).unwrap();
    assert!(published.get("port").is_none(), "{published}");
    let socket = profile
        .0
        .join("mcp")
        .join(published["socket"].as_str().unwrap());
    use std::os::unix::fs::FileTypeExt;
    assert!(fs::metadata(&socket).unwrap().file_type().is_socket());
    let mut process = Command::new(env!("CARGO_BIN_EXE_powermove-mcp"))
        .arg("--profile")
        .arg(&profile.0)
        .arg("--powermove-mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    let mut output = BufReader::new(process.stdout.take().unwrap());
    let mut call = |id: u64, method: &str, params: Value| -> Value {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    };
    call(1, "initialize", json!({}));
    assert_eq!(
        call(2, "tools/list", json!({}))["result"]["tools"][0]["name"],
        "probe"
    );
    let answer = call(3, "tools/call", json!({"name":"probe","arguments":{}}));
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    drop(input);
    assert!(process.wait().unwrap().success());
    server.shutdown();
    assert!(!socket.exists());
    assert!(!profile.descriptor().exists());
}

/// Sol's P1-7: the eval runner's run folders are deep
/// (`<runs>/<task>/<slot>/profile/mcp/<pid>.sock` reached 127 bytes, past
/// macOS's 104-byte `sun_path`). The host starts there as the runner starts
/// it (`--listen`, working directory the profile, under a Seatbelt profile
/// that allows writes and Unix sockets only inside the run folder), answers
/// the runner on stdio, and the stock proxy reaches its bridge.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "the eval runner confines with the Mac's sandbox-exec")]
fn the_eval_host_and_proxy_work_under_the_runners_long_run_path() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let base = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(pm_kernel::new_id("aero-eval-runs"));
    let mut run = base
        .join("cut-drop-flubbed-take")
        .join("aero-gpt-6.2-sol-high-r1");
    // At least the length Sol measured for the lane's own runs folder.
    let socket_len = |run: &PathBuf| run.join("profile/mcp/99999.sock").as_os_str().len();
    while socket_len(&run) < 127 {
        run = run.join("r");
    }
    let profile = run.join("profile");
    let exports = run.join("exports");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&exports).unwrap();
    let root = base.to_str().unwrap().to_owned();
    let seatbelt = format!(
        "(version 1)\n(allow default)\n(deny network*)\n\
         (allow network* (local unix-socket (subpath \"{root}\")) (remote unix-socket (subpath \"{root}\")))\n\
         (deny file-write*)\n(allow file-write* (subpath \"{root}\") (subpath \"/dev\"))\n",
    );
    let tmp = base.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let confined = |args: &[&str]| {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command
            .arg("-p")
            .arg(&seatbelt)
            // Where a build that isn't bundled finds FFmpeg: macOS drops it
            // on the way through sandbox-exec, so it is said again after.
            .arg("/usr/bin/env")
            .args(std::env::vars().filter(|(k, _)| k.starts_with("DYLD_")).map(|(k, v)| format!("{k}={v}")))
            .arg(env!("CARGO_BIN_EXE_powermove-mcp"))
            .args(args)
            .current_dir(&profile)
            .env("TMPDIR", &tmp)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    };
    let mut host = confined(&[
        "--profile",
        profile.to_str().unwrap(),
        "--exports",
        exports.to_str().unwrap(),
        "--listen",
    ])
    .spawn()
    .unwrap();
    let mut host_in = host.stdin.take().unwrap();
    let mut host_out = BufReader::new(host.stdout.take().unwrap());
    let mut line = String::new();
    writeln!(
        host_in,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})
    )
    .unwrap();
    assert!(
        host_out.read_line(&mut line).unwrap() > 0,
        "the host stopped before initialize"
    );
    let init: Value = serde_json::from_str(&line).unwrap();
    assert!(init["result"]["capabilities"].is_object(), "{init}");
    let descriptor: Value =
        serde_json::from_slice(&fs::read(profile.join("mcp/connection.json")).unwrap()).unwrap();
    let socket = profile
        .join("mcp")
        .join(descriptor["socket"].as_str().unwrap());
    assert!(socket.as_os_str().len() >= 104, "{}", socket.display());
    let mut proxy = confined(&["--profile", profile.to_str().unwrap(), "--powermove-mcp"])
        .spawn()
        .unwrap();
    let mut proxy_in = proxy.stdin.take().unwrap();
    let mut proxy_out = BufReader::new(proxy.stdout.take().unwrap());
    let mut call = |id: u64, method: &str| -> Value {
        writeln!(
            proxy_in,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"protocolVersion":"2025-06-18"}})
        )
        .unwrap();
        let mut line = String::new();
        assert!(proxy_out.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    };
    call(1, "initialize");
    let tools = call(2, "tools/list");
    assert!(
        tools["result"]["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "run_script")),
        "{tools}"
    );
    drop(proxy_in);
    assert!(proxy.wait().unwrap().success());
    drop(host_in);
    let _ = host.wait();
    assert!(!socket.exists(), "the host removes its socket");
    let _ = fs::remove_dir_all(&base);
}

/// As the app asks a helper for the library.
fn ask_for_library(
    profile: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<pm_mcp::transport::HandoffOutcome> {
    use pm_mcp::transport::{HANDOFF_WAIT, request_headless_handoff};
    request_headless_handoff(profile, timeout, HANDOFF_WAIT, || {})
}

#[test]
fn headless_handoff_releases_descriptor_and_refuses_app_or_unauthenticated() {
    use pm_mcp::transport::{HandoffHandler, HandoffOutcome};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpStream,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    struct TestHandoff {
        released: Arc<AtomicUsize>,
    }
    impl HandoffHandler for TestHandoff {
        fn release(&self) -> Result<()> {
            self.released.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    // 1. An app-role server advertises "app" and is ignored by request_headless_handoff.
    let app_profile = Profile::new();
    let mut app_server = app_profile.start().unwrap();
    let app_desc: Value =
        serde_json::from_slice(&fs::read(app_profile.descriptor()).unwrap()).unwrap();
    assert_eq!(app_desc["role"], "app");
    assert_eq!(
        ask_for_library(&app_profile.0, Duration::from_secs(2)).unwrap(),
        HandoffOutcome::NoHeadlessHost
    );
    assert!(app_profile.descriptor().exists());
    // Direct handoff method sent to an app-role server is refused explicitly.
    let port = app_desc["port"].as_u64().unwrap() as u16;
    let token = app_desc["token"].as_str().unwrap();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    writeln!(stream, "{}", json!({"id":0,"method":"connect","token":token})).unwrap();
    let mut line = String::new();
    assert!(reader.read_line(&mut line).unwrap() > 0);
    line.clear();
    writeln!(stream, "{}", json!({"id":1,"method":"handoff"})).unwrap();
    assert!(reader.read_line(&mut line).unwrap() > 0);
    let refused: Value = serde_json::from_str(&line).unwrap();
    assert!(refused["error"].as_str().is_some(), "{refused}");
    drop(reader);
    drop(stream);
    app_server.shutdown();

    // 2. A headless server advertises "mcp-headless", rejects unauthenticated handoff,
    //    and yields cleanly on authenticated handoff.
    let profile = Profile::new();
    let released = Arc::new(AtomicUsize::new(0));
    let mut headless = LoopbackServer::start_headless_with(
        &profile.0,
        || Connection,
        TestHandoff {
            released: released.clone(),
        },
    )
    .unwrap();
    let desc: Value = serde_json::from_slice(&fs::read(profile.descriptor()).unwrap()).unwrap();
    assert_eq!(desc["role"], "mcp-headless");

    // Unauthenticated handoff is rejected without touching the server.
    let port = desc["port"].as_u64().unwrap() as u16;
    let mut unauth = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    unauth.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut reader = BufReader::new(unauth.try_clone().unwrap());
    writeln!(unauth, "{}", json!({"id":1,"method":"handoff"})).unwrap();
    let mut line = String::new();
    assert!(reader.read_line(&mut line).unwrap() > 0);
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|e| e.contains("Unauthorized")),
        "{reply}"
    );
    assert_eq!(released.load(Ordering::SeqCst), 0);
    drop(reader);
    drop(unauth);

    // Authenticated handoff releases the lock and removes connection.json so
    // an app-role server can bind immediately.
    assert_eq!(
        ask_for_library(&profile.0, Duration::from_secs(2)).unwrap(),
        HandoffOutcome::HandedOff
    );
    assert_eq!(released.load(Ordering::SeqCst), 1);
    assert!(!profile.descriptor().exists());
    let mut replacement = profile.start().unwrap();
    let replacement_desc: Value =
        serde_json::from_slice(&fs::read(profile.descriptor()).unwrap()).unwrap();
    assert_eq!(replacement_desc["role"], "app");
    // Shutting down the old headless guard must not remove the replacement app's descriptor.
    headless.shutdown();
    assert!(profile.descriptor().exists());
    replacement.shutdown();
    assert!(!profile.descriptor().exists());
}

#[test]
fn a_host_that_is_exporting_serves_on_and_is_waited_for() {
    use pm_mcp::transport::{HandoffHandler, HandoffOutcome, request_headless_handoff};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    struct Exporting(Arc<AtomicBool>);
    impl HandoffHandler for Exporting {
        fn check(&self) -> Result<()> {
            if self.0.load(Ordering::SeqCst) {
                return Err(pm_mcp::Error::invalid("busy exporting"));
            }
            Ok(())
        }
        fn release(&self) -> Result<()> {
            assert!(
                !self.0.load(Ordering::SeqCst),
                "it let go during the export"
            );
            Ok(())
        }
    }

    let profile = Profile::new();
    let exporting = Arc::new(AtomicBool::new(true));
    let mut headless = LoopbackServer::start_headless_with(
        &profile.0,
        || Connection,
        Exporting(exporting.clone()),
    )
    .unwrap();
    let waited = AtomicBool::new(false);
    let ask = |busy| {
        request_headless_handoff(&profile.0, Duration::from_secs(2), busy, || {
            waited.store(true, Ordering::SeqCst);
        })
        .unwrap()
    };
    assert_eq!(
        ask(Duration::from_millis(300)),
        HandoffOutcome::StillWorking
    );
    assert!(waited.load(Ordering::SeqCst), "it never said that it waits");
    assert!(profile.descriptor().exists());
    assert!(pm_mcp::transport::has_running_host(&profile.0).unwrap());
    let ends = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        exporting.store(false, Ordering::SeqCst);
    });
    assert_eq!(ask(Duration::from_secs(20)), HandoffOutcome::HandedOff);
    ends.join().unwrap();
    headless.shutdown();
}

/// What the person's Stop reaches: an export that refuses the handoff, and a
/// call the handoff waits for. Only a fresh request, for this very process.
#[test]
fn a_request_to_stop_reaches_a_host_before_and_during_its_handoff() {
    use pm_mcp::transport::{HandoffHandler, HandoffOutcome, request_headless_handoff};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant, SystemTime};

    /// Exports until stopped once, then works on a call until stopped again.
    struct Working(Arc<AtomicUsize>);
    impl HandoffHandler for Working {
        fn check(&self) -> Result<()> {
            if self.0.load(Ordering::SeqCst) == 0 {
                return Err(pm_mcp::Error::invalid("busy exporting"));
            }
            Ok(())
        }
        fn stop(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn release(&self) -> Result<()> {
            let began = Instant::now();
            while self.0.load(Ordering::SeqCst) < 2 && began.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        }
    }
    let profile = Profile::new();
    let stopped = Arc::new(AtomicUsize::new(0));
    let _host =
        LoopbackServer::start_headless_with(&profile.0, || Connection, Working(stopped.clone()))
            .unwrap();
    let request = profile.0.join("mcp/handoff.stop");
    let write = |pid: u32| fs::write(&request, json!({"pid":pid}).to_string()).unwrap();
    let ask =
        |busy| request_headless_handoff(&profile.0, Duration::from_secs(2), busy, || {}).unwrap();
    let brief = Duration::from_millis(400);

    write(std::process::id() + 1);
    assert_eq!(ask(brief), HandoffOutcome::StillWorking);
    assert_eq!(
        stopped.load(Ordering::SeqCst),
        0,
        "meant for another process"
    );
    write(std::process::id());
    fs::File::options()
        .write(true)
        .open(&request)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(120))
        .unwrap();
    assert_eq!(ask(brief), HandoffOutcome::StillWorking);
    assert_eq!(
        stopped.load(Ordering::SeqCst),
        0,
        "left behind by an earlier app"
    );

    write(std::process::id());
    assert_eq!(ask(brief), HandoffOutcome::StillWorking);
    assert_eq!(stopped.load(Ordering::SeqCst), 1, "one request, one stop");
    assert!(!request.exists());
    // It agreed and no longer listens.
    write(std::process::id());
    assert_ne!(ask(Duration::from_secs(10)), HandoffOutcome::StillWorking);
    assert_eq!(stopped.load(Ordering::SeqCst), 2);
    assert!(!request.exists());
}

/// A helper that is stuck is ended, once the person chose to stop it. The app
/// itself, or anything else that isn't a helper, never is.
#[test]
fn a_helper_that_does_not_stop_is_ended_and_nothing_else_is() {
    use pm_mcp::transport::stop_headless_host;
    use std::io::BufRead as _;
    use std::time::{Duration, Instant};

    let holding = |profile: &Profile, flag: &str| {
        fs::create_dir_all(profile.0.join("store")).unwrap();
        let mut child = Command::new("python3")
            .args([
                "-c",
                "import fcntl,json,os,signal,sys,time
signal.signal(signal.SIGTERM,signal.SIG_IGN)
library=open(sys.argv[1]+'/store/library.lock','w'); json.dump({'pid':os.getpid()},library); library.flush()
handoff=open(sys.argv[1]+'/mcp/handoff.lock','w'); fcntl.flock(handoff,fcntl.LOCK_EX)
print('held',flush=True); time.sleep(60)",
            ])
            .arg(&profile.0)
            .arg(flag)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut held = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut held)
            .unwrap();
        assert_eq!(held, "held\n");
        child
    };
    let profile = Profile::new();
    let mut stuck = holding(&profile, "--powermove-mcp");
    let began = Instant::now();
    stop_headless_host(&profile.0, Duration::from_millis(300));
    assert!(
        began.elapsed() >= Duration::from_millis(300),
        "it had no time to stop"
    );
    assert!(!stuck.wait().unwrap().success());
    assert!(!profile.0.join("mcp/handoff.stop").exists());

    let profile = Profile::new();
    let mut app = holding(&profile, "--gui");
    stop_headless_host(&profile.0, Duration::from_millis(100));
    let alive = app.try_wait().unwrap().is_none();
    let _ = app.kill();
    let _ = app.wait();
    assert!(alive, "it ended what isn't a helper");
    assert!(!profile.0.join("mcp/handoff.stop").exists());
}

#[test]
fn legacy_headless_descriptor_without_role_is_stopped_but_non_mcp_process_is_untouched() {
    use pm_mcp::transport::HandoffOutcome;
    use std::time::Duration;

    // 1. Legacy descriptor (no `role` field) owned by a same-user `--powermove-mcp` process.
    let profile = Profile::new();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut legacy_mcp = Command::new("python3")
        .args(["-c", "import time; time.sleep(30)", "--powermove-mcp"])
        .spawn()
        .unwrap();
    profile.write(&descriptor(legacy_mcp.id(), port));
    assert_eq!(
        ask_for_library(&profile.0, Duration::from_secs(2)).unwrap(),
        HandoffOutcome::HandedOff
    );
    let status = legacy_mcp.wait().unwrap();
    assert!(!status.success(), "legacy MCP process should be terminated");
    assert!(!profile.descriptor().exists());

    // 2. Legacy descriptor (no `role` field) owned by a non-MCP process (e.g. legacy GUI app)
    //    must never be terminated.
    let profile = Profile::new();
    let mut gui_like = Command::new("python3")
        .args(["-c", "import time; time.sleep(30)", "--gui"])
        .spawn()
        .unwrap();
    profile.write(&descriptor(gui_like.id(), port));
    assert_eq!(
        ask_for_library(&profile.0, Duration::from_secs(2)).unwrap(),
        HandoffOutcome::NoHeadlessHost
    );
    assert!(gui_like.try_wait().unwrap().is_none());
    assert!(profile.descriptor().exists());
    let _ = gui_like.kill();
    let _ = gui_like.wait();
}

/// The app waits for a helper that is finishing a call, longer than for one
/// that doesn't answer at all.
#[test]
fn a_busy_headless_host_is_waited_for() {
    use pm_mcp::transport::{HandoffHandler, HandoffOutcome};
    use std::time::Duration;

    struct Finishing;
    impl HandoffHandler for Finishing {
        fn release(&self) -> Result<()> {
            std::thread::sleep(Duration::from_millis(1500));
            Ok(())
        }
    }
    let profile = Profile::new();
    let _host = LoopbackServer::start_headless_with(&profile.0, || Connection, Finishing).unwrap();
    assert_eq!(
        ask_for_library(&profile.0, Duration::from_millis(500)).unwrap(),
        HandoffOutcome::HandedOff
    );
}

/// Frozen before it was asked, a host still has the library: that is a wait,
/// which the person can end, and not a library that won't open.
#[test]
fn a_host_that_never_answers_is_waited_for_until_it_ends() {
    use pm_mcp::transport::{HandoffOutcome, request_headless_handoff};
    use std::io::Read as _;
    let profile = Profile::new();
    // Accepts connections, as the system does for a frozen process.
    let mut frozen = std::process::Command::new("python3")
        .args([
            "-c",
            "import socket,time
s=socket.create_server(('127.0.0.1',0),backlog=32); print('%05d'%s.getsockname()[1],flush=True); time.sleep(60)",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = [0; 5];
    frozen.stdout.as_mut().unwrap().read_exact(&mut port).unwrap();
    let mut record: Value = serde_json::from_slice(&descriptor(
        frozen.id(),
        std::str::from_utf8(&port).unwrap().parse().unwrap(),
    ))
    .unwrap();
    record["role"] = json!("mcp-headless");
    profile.write(record.to_string().as_bytes());
    let waited = AtomicBool::new(false);
    let ask = |busy| {
        request_headless_handoff(&profile.0, Duration::from_secs(5), busy, || {
            waited.store(true, Ordering::SeqCst)
        })
        .unwrap()
    };
    assert_eq!(ask(Duration::from_millis(300)), HandoffOutcome::StillWorking);
    assert!(waited.load(Ordering::SeqCst), "nobody was told");
    assert!(profile.descriptor().exists(), "it was given up on");
    // The person has it stopped during the next wait.
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| ask(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!asked.is_finished());
        frozen.kill().unwrap();
        frozen.wait().unwrap();
        assert_eq!(asked.join().unwrap(), HandoffOutcome::HandedOff);
    });
}

/// A host for two: what a call of `invoke` works on until it is let go or its
/// client is lost.
struct Together {
    lost: Arc<AtomicBool>,
    finish: Arc<AtomicBool>,
    ended: Arc<AtomicUsize>,
    progress: Option<Box<dyn FnMut(Value) + Send>>,
}
impl ToolConnection for Together {
    fn set_progress(&mut self, progress: Option<Box<dyn FnMut(Value) + Send>>) {
        self.progress = progress;
    }
    fn list(&mut self) -> Result<Value> {
        Ok(json!([]))
    }
    fn invoke(&mut self, name: &str, _: Value) -> Result<Value> {
        if name == "large" {
            return Ok(json!("x".repeat(16 << 20)));
        }
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(20) {
            let halted = self.lost.load(Ordering::SeqCst);
            if halted || self.finish.load(Ordering::SeqCst) {
                self.ended.fetch_add(1, Ordering::SeqCst);
                return Ok(json!(if halted { "halted" } else { "done" }));
            }
            if let Some(progress) = &mut self.progress {
                progress(json!("x".repeat(1 << 20)));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("nothing ended the call");
    }
    fn disconnect(&mut self) -> Result<()> {
        Ok(())
    }
    fn lost_flag(&self) -> Option<Arc<AtomicBool>> {
        Some(self.lost.clone())
    }
}
struct Shared {
    profile: Profile,
    host: LoopbackServer,
    finish: Arc<AtomicBool>,
    ended: Arc<AtomicUsize>,
    /// Calls that had ended when the library was let go of.
    released: Arc<AtomicUsize>,
}
impl Shared {
    fn new() -> Self {
        struct Lets(Arc<AtomicUsize>, Arc<AtomicUsize>);
        impl pm_mcp::transport::HandoffHandler for Lets {
            fn release(&self) -> Result<()> {
                self.1.store(self.0.load(Ordering::SeqCst), Ordering::SeqCst);
                Ok(())
            }
        }
        let profile = Profile::new();
        let finish = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicUsize::new(0));
        let released = Arc::new(AtomicUsize::new(usize::MAX));
        let made = (finish.clone(), ended.clone());
        let host = LoopbackServer::start_headless_with(
            &profile.0,
            move || Together {
                lost: Arc::default(),
                finish: made.0.clone(),
                ended: made.1.clone(),
                progress: None,
            },
            Lets(ended.clone(), released.clone()),
        )
        .unwrap();
        Self { profile, host, finish, ended, released }
    }
    fn client(&self) -> Client {
        Client::connect(&self.profile)
    }
    fn ask(&self) -> pm_mcp::transport::HandoffOutcome {
        ask_for_library(&self.profile.0, Duration::from_secs(5)).unwrap()
    }
}
struct Client(TcpStream, BufReader<TcpStream>);
impl Client {
    fn connect(profile: &Profile) -> Self {
        let record: Value = serde_json::from_slice(&fs::read(profile.descriptor()).unwrap()).unwrap();
        let port = record["port"].as_u64().unwrap() as u16;
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut client = Self(stream.try_clone().unwrap(), BufReader::new(stream));
        writeln!(client.0, "{}", json!({"id":0,"method":"connect","token":record["token"]})).unwrap();
        assert_eq!(client.answer().unwrap()["result"]["connected"], true);
        client
    }
    fn call(&mut self, id: u32) {
        let call = json!({"id":id,"method":"tools/call","name":"work","arguments":{}});
        writeln!(self.0, "{call}").unwrap();
    }
    /// `None` once the connection has ended.
    fn answer(&mut self) -> Option<Value> {
        let mut line = String::new();
        self.1.read_line(&mut line).unwrap();
        (!line.is_empty()).then(|| serde_json::from_str(&line).unwrap())
    }
}

/// A second agent that joined a helper finishes its call before the library
/// changes hands, gets its answer, and begins no other.
#[test]
fn another_agents_call_is_finished_before_the_library_changes_hands() {
    let shared = Shared::new();
    let (mut busy, mut idle) = (shared.client(), shared.client());
    busy.call(1);
    busy.call(2);
    std::thread::sleep(Duration::from_millis(200));
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| shared.ask());
        assert_eq!(idle.answer(), None, "one at rest is closed at once");
        // Longer than the moment a finished connection has to close.
        std::thread::sleep(Duration::from_millis(5500));
        assert!(!asked.is_finished(), "the library went during the call");
        shared.finish.store(true, Ordering::SeqCst);
        assert_eq!(busy.answer().unwrap(), json!({"id":1,"result":"done"}));
        assert_eq!(asked.join().unwrap(), pm_mcp::transport::HandoffOutcome::HandedOff);
    });
    assert_eq!(shared.released.load(Ordering::SeqCst), 1);
    assert_eq!(shared.ended.load(Ordering::SeqCst), 1, "the next call ran too");
}
#[test]
fn a_stop_or_a_lost_client_ends_another_agents_call() {
    for stopped in [true, false] {
        let shared = Shared::new();
        let mut busy = shared.client();
        busy.call(1);
        std::thread::sleep(Duration::from_millis(200));
        std::thread::scope(|scope| {
            let asked = scope.spawn(|| shared.ask());
            std::thread::sleep(Duration::from_millis(500));
            assert!(!asked.is_finished());
            if stopped {
                let request = shared.profile.0.join("mcp/handoff.stop");
                fs::write(request, json!({"pid":std::process::id()}).to_string()).unwrap();
                assert_eq!(busy.answer().unwrap()["result"], "halted");
            } else {
                busy.0.shutdown(std::net::Shutdown::Both).unwrap();
            }
            assert_eq!(asked.join().unwrap(), pm_mcp::transport::HandoffOutcome::HandedOff);
        });
        assert_eq!(shared.released.load(Ordering::SeqCst), 1);
    }
}
/// An agent that freezes with its answer on the way never takes it.
#[test]
fn an_answer_nobody_reads_does_not_keep_the_library() {
    for asked in [true, false] {
        let mut shared = Shared::new();
        let mut frozen = shared.client();
        writeln!(frozen.0, "{}", json!({"id":1,"method":"tools/call","name":"large","arguments":{}})).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let began = Instant::now();
        if asked {
            assert_eq!(shared.ask(), pm_mcp::transport::HandoffOutcome::HandedOff);
        } else {
            shared.host.shutdown();
        }
        let took = began.elapsed();
        assert!(took < Duration::from_secs(8), "{took:?}");
    }
}
/// Nor does one that freezes during a call that tells its progress, once the
/// person stops it.
#[test]
fn progress_nobody_reads_does_not_outlast_a_stop() {
    let mut shared = Shared::new();
    let mut frozen = shared.client();
    let call = json!({"id":1,"method":"tools/call","name":"work","arguments":{},"progress":true});
    writeln!(frozen.0, "{call}").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let clients = shared.host.clients();
    let began = Instant::now();
    clients.leave();
    shared.host.shutdown();
    let took = began.elapsed();
    assert!(took < pm_mcp::transport::STOP_WAIT, "{took:?}");
    assert_eq!(shared.ended.load(Ordering::SeqCst), 1);
}
/// The person stops the work, then the app is quit: the host stays, refuses
/// what was sent before, and later works for the same agent again.
#[test]
fn a_stopped_agent_that_joined_a_host_can_work_again() {
    let shared = Shared::new();
    let mut busy = shared.client();
    busy.call(1);
    busy.call(2);
    std::thread::sleep(Duration::from_millis(200));
    shared.host.clients().stop();
    assert_eq!(busy.answer().unwrap()["result"], "halted");
    let refused = busy.answer().unwrap();
    assert!(refused["error"].as_str().unwrap().contains("did not run"), "{refused}");
    std::thread::sleep(pm_mcp::transport::STOP_WAIT);
    shared.finish.store(true, Ordering::SeqCst);
    busy.call(3);
    assert_eq!(busy.answer().unwrap(), json!({"id":3,"result":"done"}));
    // That stop says nothing about a call the library is asked for during.
    shared.finish.store(false, Ordering::SeqCst);
    busy.call(4);
    std::thread::sleep(Duration::from_millis(200));
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| shared.ask());
        std::thread::sleep(Duration::from_secs(1));
        shared.finish.store(true, Ordering::SeqCst);
        assert_eq!(busy.answer(), Some(json!({"id":4,"result":"done"})));
        assert_eq!(asked.join().unwrap(), pm_mcp::transport::HandoffOutcome::HandedOff);
    });
}
/// The app never waits for what an agent runs in it, or it couldn't quit.
#[test]
fn the_app_quits_during_an_agents_call() {
    let profile = Profile::new();
    let ended = Arc::new(AtomicUsize::new(0));
    let made = ended.clone();
    let mut app = LoopbackServer::start_with(&profile.0, move || Together {
        lost: Arc::default(),
        finish: Arc::default(),
        ended: made.clone(),
        progress: None,
    })
    .unwrap();
    let mut client = Client::connect(&profile);
    client.call(1);
    std::thread::sleep(Duration::from_millis(300));
    let began = Instant::now();
    app.shutdown();
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(ended.load(Ordering::SeqCst), 1);
}
