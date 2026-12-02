//! An external MCP client (the stock `--powermove-mcp` stdio proxy, as an
//! agent in the person's own terminal starts it) never moves the person's
//! playhead or playback: transport commands are private, like an in-app run's.
use pm_kernel::{
    KernelActor, KernelConfig, KernelHandle,
    session::{ShellCall, ShellReply},
    state::{StateOp, StateTransaction, UiState},
};
use pm_mcp::{
    Automation, CaptureRequest, EngineHook, McpSession, Result, automation::SurfaceHook,
    services::FrozenProject, transport::LoopbackServer,
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

/// The app window as far as transport goes: a command that reaches it moves
/// the published UI transport, exactly as the app's own `transport.*` do.
struct Window {
    kernel: KernelHandle,
    project: String,
    transport: Mutex<(f64, bool)>,
    commands: Mutex<Vec<String>>,
}
impl Window {
    fn publish(&self) {
        let (time, playing) = *self.transport.lock().unwrap();
        let mut ui = UiState::default();
        ui.transport =
            pm_model::json::parse(&json!({"time":time,"playing":playing}).to_string()).unwrap();
        self.kernel
            .state_transaction(StateTransaction {
                ops: vec![StateOp::Ui {
                    project: self.project.clone(),
                    next: ui,
                }],
                ..Default::default()
            })
            .wait()
            .unwrap()
            .unwrap();
    }
}
impl SurfaceHook for Window {
    fn call(&self, tool: &str, _: Option<&str>, args: &Value) -> Result<Value> {
        let command = args["command"].as_str().unwrap_or_default().to_owned();
        self.commands
            .lock()
            .unwrap()
            .push(format!("{tool} {command}"));
        if tool == "run_command" {
            let mut transport = self.transport.lock().unwrap();
            match command.as_str() {
                "transport.play" => transport.1 = true,
                "transport.pause" => transport.1 = false,
                "transport.seek" => transport.0 = args["args"][0].as_f64().unwrap_or(0.),
                _ => {}
            }
            drop(transport);
            self.publish();
        }
        Ok(json!({"ran":true}))
    }
}
struct Frames(Mutex<Vec<f64>>);
impl EngineHook for Frames {
    fn capture(&self, request: &CaptureRequest) -> Result<Value> {
        self.0.lock().unwrap().extend(&request.times);
        Ok(json!({"images":["data:image/png;base64,AAAA"]}))
    }
    fn capture_snapshot(&self, request: &CaptureRequest, _: &FrozenProject) -> Result<Value> {
        self.capture(request)
    }
}

fn transport(host: &Mutex<Automation>, id: &str) -> (f64, bool) {
    let host = host.lock().unwrap();
    let playing = host
        .state()
        .ui
        .get(id)
        .and_then(|ui| ui.transport.get("playing"))
        .and_then(pm_model::Value::as_bool)
        .unwrap_or(false);
    (host.playhead(id), playing)
}

#[test]
fn external_scripts_and_renders_never_move_the_users_transport() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("external-transport"));
    let library = root.join("library");
    let profile = root.join("profile");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::create_dir_all(profile.join("mcp")).unwrap();
    let profile = profile.canonicalize().unwrap();
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(library.join("journals")),
        backup_root: Some(library.join("backups")),
        ..Default::default()
    });
    let reply = actor
        .handle()
        .shell(ShellCall::AttachLibrary {
            profile: library.clone(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait()
        .unwrap()
        .unwrap();
    assert!(matches!(reply, ShellReply::Library(_)));
    let mut automation = Automation::attached(
        pm_mcp::app_host::Host::new(actor.handle(), library.clone()),
        library.join("exports"),
    );
    let id = automation
        .create_project(&json!({"name":"Synthetic external transport"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    let window = Arc::new(Window {
        kernel: actor.handle(),
        project: id.clone(),
        transport: Mutex::new((3.25, false)),
        commands: Mutex::default(),
    });
    window.publish();
    let frames = Arc::new(Frames(Mutex::default()));
    automation.surfaces = Some(window.clone());
    automation.engine = Some(frames.clone());
    let host = Arc::new(Mutex::new(automation));
    assert_eq!(transport(&host, &id), (3.25, false));

    // The running app's bridge, reached by the stock stdio proxy.
    let shared = host.clone();
    let mut server =
        LoopbackServer::start_unix_with(&profile, move || McpSession::new(shared.clone())).unwrap();
    let mut proxy = Command::new(env!("CARGO_BIN_EXE_powermove-mcp"))
        .arg("--profile")
        .arg(&profile)
        .arg("--powermove-mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = proxy.stdin.take().unwrap();
    let mut output = BufReader::new(proxy.stdout.take().unwrap());
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}})
    )
    .unwrap();
    input.flush().unwrap();
    let mut line = String::new();
    assert!(output.read_line(&mut line).unwrap() > 0, "initialize");
    let mut next = 0;
    let mut tool = |name: &str, arguments: Value| -> Value {
        next += 1;
        let params = json!({"name":name,"arguments":arguments});
        let request = json!({"jsonrpc":"2.0","id":next,"method":"tools/call","params":params});
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"].clone()
    };
    tool(
        "start_session",
        json!({"prompt":"Synthetic external transport"}),
    );

    let ran = tool(
        "run_script",
        json!({"script":"const play = await pm.commands.run('transport.play');\n\
            const seek = await pm.commands.run('transport.seek', [7.5]);\n\
            const pause = await pm.commands.run('transport.pause');\n\
            const loop = await pm.commands.run('transport.loop');\n\
            return { play, seek, pause, loop, playhead: (await pm.project.state()).playhead };"}),
    );
    let text = ran["content"][0]["text"].as_str().unwrap();
    let result: Value = serde_json::from_str(text).unwrap();
    let value = &result["value"];
    for command in ["play", "pause", "loop"] {
        assert_eq!(value[command]["ran"], false, "{command}: {text}");
        assert_eq!(value[command]["scope"], "agent", "{command}: {text}");
    }
    assert_eq!(
        value["seek"],
        json!({"ran":true,"scope":"agent","time":7.5}),
        "{text}"
    );
    assert_eq!(
        value["playhead"], 7.5,
        "the session reads its own time: {text}"
    );
    assert_eq!(transport(&host, &id), (3.25, false), "the user's transport");
    assert!(
        !window
            .commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("transport.")),
        "no transport command reached the window: {:?}",
        window.commands.lock().unwrap()
    );

    // A private look at another time leaves the user's transport alone too.
    let rendered = tool("render_frames", json!({"times":[1.5]}));
    assert_eq!(rendered["content"][1]["type"], "image", "{rendered}");
    assert_eq!(*frames.0.lock().unwrap(), vec![1.5]);
    assert_eq!(transport(&host, &id), (3.25, false), "the user's transport");
    // The private time holds across later calls instead of following the UI.
    let state = tool("get_project_state", json!({"indexOnly":true}));
    let state: Value = serde_json::from_str(state["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(state["composition"]["playhead"], 7.5, "{state}");

    tool("finish_session", json!({"commit":true}));
    drop(input);
    assert!(proxy.wait().unwrap().success());
    server.shutdown();
    let _ = host.lock().unwrap().close_headless();
    drop(host);
    drop(window);
    actor.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
