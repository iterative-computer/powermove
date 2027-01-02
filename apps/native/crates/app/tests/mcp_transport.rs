//! Real app executable, disposable profile and a read-only corpus source.
use base64::Engine as _;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    time::Duration,
};
struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<String>,
    next: u64,
}
impl Client {
    fn new(profile: &std::path::Path, project: Option<&std::path::Path>) -> Self {
        Self::with_env(profile, project, &[])
    }
    fn with_env(
        profile: &std::path::Path,
        project: Option<&std::path::Path>,
        env: &[(&str, &std::path::Path)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_powermove-native"));
        command.args(["--powermove-mcp", "--profile"]).arg(profile);
        command.envs(env.iter().copied());
        if let Some(project) = project {
            command.arg(project);
        }
        Self::spawn(command)
    }
    fn spawn(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input: Some(input),
            output: rx,
            next: 0,
        }
    }
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(
            self.input.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params})
        )
        .unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
        let line = self
            .output
            .recv_timeout(Duration::from_secs(30))
            .expect("MCP response timed out");
        let result: Value = serde_json::from_str(&line).expect("stdout must contain JSON-RPC only");
        assert_eq!(result["id"], self.next);
        assert!(result.get("error").is_none(), "{result}");
        result["result"].clone()
    }
    fn tool(&mut self, name: &str, args: Value) -> Value {
        let r = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(r["isError"], false, "{r}");
        serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap()
    }
    /// Ends the session as a client does: its input closes, the server exits.
    fn finish(mut self) {
        self.input.take();
        assert!(self.child.wait().unwrap().success());
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn bundled_mcp_does_not_register_as_the_editor() {
    let root = tempfile::tempdir().unwrap();
    let contents = root.path().join("Launch Test.app/Contents");
    let editor = contents.join("MacOS/Powermove");
    let helper = contents.join("Helpers/pm-mcp");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::create_dir_all(contents.join("Helpers")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_powermove-native"), &editor).unwrap();
    std::os::unix::fs::symlink("../MacOS/Powermove", &helper).unwrap();
    let id = "com.powermove.native.dev.mcp-launch-test";
    let plist = include_str!("../../../bundle/Info.plist")
        .replace("com.powermove.native.dev", id)
        .replace("powermove-native", "Powermove");
    std::fs::write(contents.join("Info.plist"), plist).unwrap();

    // Exercise the exact command already saved by external clients.
    let mut command = Command::new(editor);
    command.args(["--powermove-mcp", "--profile"]).arg(root.path().join("profile"));
    let mut client = Client::spawn(command);
    client.rpc("initialize", json!({}));
    let pid = client.child.id().to_string();
    let info = || {
        let info = Command::new("/usr/bin/lsappinfo").args(["info", &pid]).output().unwrap();
        String::from_utf8(info.stdout).unwrap()
    };
    // Nothing has needed AppKit yet, so it isn't an app at all.
    let idle = info();
    assert!(!idle.contains("pm-mcp") && !idle.contains(id), "{idle}");
    // Text does: AppKit has finished launching once its first font is found.
    client.tool("create_project", json!({"name":"Text"}));
    client.tool("start_session", json!({"prompt":"Set text"}));
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"t","layerType":"text","name":"t","content":{"text":"Hi"}}]}),
    );
    let info = info();
    assert!(info.contains("/Contents/Helpers/pm-mcp"), "{info}");
    assert!(!info.contains(id), "{info}");
    client.finish();
}

#[test]
fn app_headless_imports_and_updates_svg_layers() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("mark.svg");
    std::fs::write(
        &path,
        br#"<svg width="100" height="80">
            <g id="frame"><rect id="mark" width="20" height="30"/></g>
            <circle id="retired" cx="12" cy="12" r="10"/>
            <text id="type">Outline me</text>
        </svg>"#,
    )
    .unwrap();
    let mut client = Client::new(&root.path().join("profile"), None);
    client.rpc("initialize", json!({}));
    client.tool("create_project", json!({"name":"Synthetic SVG import"}));
    client.tool(
        "start_session",
        json!({"prompt":"Exercise SVG import and source refresh"}),
    );
    let group = client.tool("import_media_to_timeline", json!({"path":path,"at":1}));
    assert!(group["layerId"].is_string());
    assert!(
        group["importReport"]["notes"][0]
            .as_str()
            .unwrap()
            .contains("Outline the text")
    );

    std::fs::write(
        &path,
        br#"<svg width="100" height="80">
            <g id="frame"><rect id="mark" width="32" height="30"/></g>
            <circle id="added" cx="12" cy="12" r="10"/>
        </svg>"#,
    )
    .unwrap();
    let updated = client.tool("update_svg_from_file", json!({"layerId":group["layerId"]}));
    assert_eq!(updated["status"], "updated");
    assert!(
        updated["importReport"]["notes"][0]
            .as_str()
            .unwrap()
            .contains("retired")
    );
    let unchanged = client.tool("update_svg_from_file", json!({"layerId":group["layerId"]}));
    assert_eq!(unchanged["status"], "up_to_date");
    assert_eq!(unchanged["revision"], updated["revision"]);

    let flat = client.tool(
        "import_media_to_timeline",
        json!({"path":path,"at":2,"svgMode":"image"}),
    );
    assert!(flat["layerId"].is_string());
    assert_ne!(flat["layerId"], group["layerId"]);
    assert!(flat.get("importReport").is_none());
    let timeline = client.tool("get_timeline", json!({})).to_string();
    assert!(timeline.contains(flat["layerId"].as_str().unwrap()));
    assert!(timeline.contains(group["layerId"].as_str().unwrap()));
    client.tool("finish_session", json!({"commit":true}));
    client.finish();
}

#[test]
fn app_headless_clean_reopen_handles_stale_connection_and_torn_lock() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(profile.join("store")).unwrap();
    std::fs::write(profile.join("store/library.lock"), b"{\"pid\":").unwrap();
    let mut first = Client::new(&profile, None);
    first.rpc("initialize", json!({}));
    let id = first.tool("create_project", json!({"name":"Synthetic clean reopen"}))["projectId"].clone();
    first.tool("start_session", json!({"prompt":"Synthetic reopen test"}));
    first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"synthetic","layerType":"solid","name":"Synthetic"}]}));
    first.tool("save_project", json!({}));
    first.tool("finish_session", json!({"commit":true}));
    drop(first.input.take());
    assert!(first.child.wait().unwrap().success());
    // A descriptor from a killed/older app must not force the next launch to proxy.
    let descriptor = profile.join("mcp/connection.json");
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&descriptor).unwrap();
    write!(file, "{}", json!({"version":1,"instanceId":"synthetic-stale","pid":i32::MAX,"port":1,"token":"0".repeat(64)})).unwrap();
    drop(file);
    let mut second = Client::new(&profile, None);
    second.rpc("initialize", json!({}));
    let opened = second.tool("open_project", json!({"projectId":id}));
    assert_ne!(opened["recoveryRequired"], true, "{opened}");
    second.tool("start_session", json!({"prompt":"Inspect reopened work"}));
    assert_eq!(second.tool("get_project_state", json!({"indexOnly":true}))["layerCount"], 1);
    second.tool("finish_session", json!({"commit":true}));
    drop(second.input.take());
    assert!(second.child.wait().unwrap().success());
    assert!(!descriptor.exists());
}

#[test]
fn app_headless_geometry_and_highlights_work_without_an_editor_view() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("triangle.glb");
    std::fs::write(&path, pm_scene3d::import::triangle_glb(&[[0.,0.,0.],[0.2,0.,0.],[0.,0.4,0.]], &[0,1,2])).unwrap();
    let mut client = Client::new(&root.path().join("profile"), None);
    client.rpc("initialize", json!({}));
    client.tool("create_project", json!({"name":"Synthetic headless geometry"}));
    client.tool("start_session", json!({"prompt":"Synthetic model placement"}));
    let asset = client.tool("import_media_to_timeline", json!({"path":path}))["assetId"].clone();
    client.tool("edit_3d", json!({"operation":"add_object","id":"source-scale","object":{"source":{"assetId":asset}},"keepRealWorldScale":true}));
    let source = client.tool("get_3d_scene", json!({"target":"source-scale"}));
    assert!((source["scene"]["objects"][0]["p"]["sy"]["v"].as_f64().unwrap() - 0.05_f64.sqrt() / 0.1).abs() < 1e-5);
    client.tool("edit_3d", json!({"operation":"add_object","id":"model","object":{"source":{"assetId":asset}}}));
    client.tool("edit_3d", json!({"operation":"auto_studio","target":"model"}));
    client.tool("edit_3d", json!({"operation":"drop_to_floor","target":"model"}));
    client.tool("edit_3d", json!({"operation":"set_camera","patch":{"p":{"x":0,"y":4,"z":6}}}));
    let light = client.tool("edit_3d", json!({"operation":"light_highlight","at":[0,1,0],"normal":[0,0,1]}))["result"]["id"].clone();
    let scene = client.tool("get_3d_scene", json!({}));
    let highlight = scene["scene"]["lights"].as_array().unwrap().iter().find(|l| l["id"] == light).unwrap();
    assert!(highlight["p"]["y"]["v"].as_f64().unwrap() > 0.);
    client.tool("finish_session", json!({"commit":true}));
    drop(client.input.take());
    assert!(client.child.wait().unwrap().success());
}

#[test]
fn app_mcp_interrupted_work_can_be_recovered_or_declined() {
    for decision in ["recover", "discard"] {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let mut first = Client::new(&profile, None);
        first.rpc("initialize", json!({}));
        let id = first.tool("create_project", json!({"name":"Synthetic interrupted work"}))["projectId"].clone();
        first.tool("start_session", json!({"prompt":"Synthetic interruption"}));
        first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"synthetic","layerType":"solid","name":"Synthetic"}]}));
        first.tool("finish_session", json!({"commit":true}));
        first.child.kill().unwrap();
        first.child.wait().unwrap();
        let mut second = Client::new(&profile, None);
        second.rpc("initialize", json!({}));
        let required = second.tool("open_project", json!({"projectId":id}));
        assert_eq!(required["recoveryRequired"], true);
        second.tool("open_project", json!({"projectId":id,"recovery":{"ticket":required["ticket"],"decision":decision}}));
        second.tool("start_session", json!({"prompt":"Inspect recovery decision"}));
        assert_eq!(second.tool("get_project_state", json!({"indexOnly":true}))["layerCount"], u64::from(decision == "recover"));
        second.tool("finish_session", json!({"commit":true}));
        drop(second.input.take());
        assert!(second.child.wait().unwrap().success());
    }
}

#[test]
fn app_launch_file_recovery_is_listed_and_accepts_a_command_choice() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let path = root.path().join("project.json");
    let original = serde_json::to_vec(&json!({"id":"P","name":"Synthetic working file","compId":"C","compName":"Main","w":64,"h":36,"fps":30,"dur":2,"layers":[],"assets":{},"comps":{}})).unwrap();
    std::fs::write(&path, &original).unwrap();
    let mut first = Client::new(&profile, Some(&path));
    first.rpc("initialize", json!({}));
    first.tool("start_session", json!({"prompt":"Synthetic unsaved working file"}));
    first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"synthetic","layerType":"solid","name":"Synthetic"}]}));
    first.tool("finish_session", json!({"commit":true}));
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    let mut second = Client::new(&profile, Some(&path));
    second.rpc("initialize", json!({}));
    let pending = second.tool("list_projects", json!({}))["pendingRecoveries"][0].clone();
    assert_eq!(pending["recoveryRequired"], true);
    second.tool("open_project", json!({"projectId":pending["projectId"],"recovery":{"ticket":pending["ticket"],"decision":"recover"}}));
    second.tool("start_session", json!({"prompt":"Inspect recovered working file"}));
    assert_eq!(second.tool("get_project_state", json!({"indexOnly":true}))["layerCount"], 1);
    second.tool("finish_session", json!({"commit":true}));
    drop(second.input.take());
    assert!(second.child.wait().unwrap().success());
    assert_eq!(std::fs::read(path).unwrap(), original, "EOF must not overwrite unsaved working files");
}
#[test]
fn app_recovery_from_another_file_requires_a_choice_and_keeps_declined_work() {
    fn tree(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        fn read(root: &std::path::Path, at: &std::path::Path, files: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(at).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    read(root, &path, files);
                } else {
                    files.insert(path.strip_prefix(root).unwrap().into(), std::fs::read(path).unwrap());
                }
            }
        }
        let mut files = Default::default();
        read(root, root, &mut files);
        files
    }

    for decision in ["recover", "discard"] {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let original = root.path().join("original.json");
        let restored = root.path().join("restored.json");
        let saved = serde_json::to_vec(&json!({"id":"P","name":"Synthetic restored file","compId":"C","compName":"Main","w":64,"h":36,"fps":30,"dur":2,"layers":[],"assets":{},"comps":{}})).unwrap();
        std::fs::write(&original, &saved).unwrap();
        std::fs::write(&restored, &saved).unwrap();
        let mut first = Client::new(&profile, Some(&original));
        first.rpc("initialize", json!({}));
        let source_id = first.tool("list_projects", json!({}))["currentProjectId"]
            .as_str().unwrap().to_owned();
        first.tool("start_session", json!({"prompt":"Synthetic work from another file"}));
        first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"synthetic","layerType":"solid","name":"Synthetic"}]}));
        first.tool("finish_session", json!({"commit":true}));
        first.child.kill().unwrap();
        first.child.wait().unwrap();
        std::fs::remove_file(&original).unwrap();
        let journal = profile.join("journals").join(source_id);
        let kept = tree(&journal);
        assert!(!kept.is_empty());

        let mut second = Client::new(&profile, Some(&restored));
        second.rpc("initialize", json!({}));
        let offer = second.tool("list_projects", json!({}))["pendingRecoveries"][0].clone();
        assert_eq!(offer["recovery"]["kind"], "from_other_file");
        assert_eq!(offer["recovery"]["sourceName"], "original.json");
        assert_eq!(offer["recovery"]["choices"], json!(["recover", "discard"]));
        let invalid = second.rpc("tools/call", json!({"name":"open_project","arguments":{
            "projectId":offer["projectId"],"recovery":{"ticket":offer["ticket"],"decision":"open_as_copy"}
        }}));
        assert_eq!(invalid["isError"], true, "another file's work cannot be copied unasked");
        second.tool("open_project", json!({"projectId":offer["projectId"],"recovery":{
            "ticket":offer["ticket"],"decision":decision
        }}));
        second.tool("start_session", json!({"prompt":"Inspect explicit recovery choice"}));
        assert_eq!(second.tool("get_project_state", json!({"indexOnly":true}))["layerCount"], u64::from(decision == "recover"));
        second.tool("finish_session", json!({"commit":true}));
        if decision == "discard" {
            assert_eq!(tree(&journal), kept, "declining keeps the other file's journal byte for byte");
        }
        drop(second.input.take());
        assert!(second.child.wait().unwrap().success());
        assert_eq!(std::fs::read(restored).unwrap(), saved, "EOF never overwrites the named file");
    }
}

#[test]
fn app_stdio_conformance_on_a_corpus_copy_commit_and_rollback() {
    let root = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let generated=Command::new("bun").args(["-e", "import { allProjects } from './engine/corpus/src/projects'; const p=allProjects().find(p=>!p.extensions?.length && p.doc.layers?.length); if(!p) process.exit(1); process.stdout.write(JSON.stringify(p.doc));"])
        .current_dir(repo).output().expect("Bun is required for the existing corpus generator");
    assert!(
        generated.status.success(),
        "Corpus preparation failed: {}",
        String::from_utf8_lossy(&generated.stderr)
    );
    for proxy in [false, true] {
        let case = root.path().join(if proxy { "proxy" } else { "direct" });
        std::fs::create_dir_all(&case).unwrap();
        let path = case.join("project.json");
        std::fs::write(&path, &generated.stdout).unwrap();
        let original = std::fs::read(&path).unwrap();
        let profile = case.join("profile");
        let mut owner = if proxy {
            let mut owner = Client::new(&profile, Some(&path));
            owner.rpc("initialize", json!({}));
            Some(owner)
        } else {
            None
        };
        let mut client = Client::new(&profile, if proxy { None } else { Some(&path) });
        let init=client.rpc("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}));
        assert_eq!(init["serverInfo"]["name"], "powermove");
        let tools = client.rpc("tools/list", json!({}));
        assert_eq!(tools["tools"], pm_mcp::script::listing());
        client.tool(
            "start_session",
            json!({"prompt":"Synthetic corpus transport test"}),
        );
        let baseline = client.tool("get_project_state", json!({"indexOnly":true}))["layerCount"]
            .as_u64()
            .unwrap();
        for (commit, id) in [(true, "transport-commit"), (false, "transport-rollback")] {
            if !commit {
                client.tool("start_session", json!({"prompt":"Synthetic rollback test"}));
            }
            client.tool("get_project_state", json!({"indexOnly":true}));
            client.tool("apply_commands",json!({"commands":[{"type":"add_layer","id":id,"layerType":"solid","name":"Transport test"}]}));
            client.tool("finish_session", json!({"commit":commit}));
        }
        client.tool("start_session", json!({"prompt":"Verify committed state"}));
        let state = client.tool(
            "get_project_state",
            json!({"indexOnly":true,"layerLimit":200}),
        );
        assert_eq!(state["layerCount"], baseline + 1);
        assert!(
            state["layers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["id"] == "transport-commit")
        );
        assert!(
            !state["layers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["id"] == "transport-rollback")
        );
        client.tool("finish_session", json!({"commit":true}));
        assert_eq!(
            std::fs::read(path).unwrap(),
            original,
            "MCP commit is an edit, not an implicit file save"
        );
        drop(client.input.take());
        assert!(client.child.wait().unwrap().success());
        if let Some(owner) = owner.as_mut() {
            drop(owner.input.take());
            assert!(owner.child.wait().unwrap().success());
        }
        assert!(!profile.join("mcp/connection.json").exists());
    }
}

/// Effects compile in the helper the app bundle carries beside its executable.
/// Built once per test binary: every `cargo build` links the executable into
/// place again (remove, then link), so a build per test left a moment in which
/// another test's app could not start the compiler.
fn glsl_compiler() -> std::path::PathBuf {
    static COMPILER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    COMPILER.get_or_init(build_glsl_compiler).clone()
}
fn build_glsl_compiler() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("POWERMOVE_GLSL_COMPILER") {
        return path.into();
    }
    let output = Command::new(env!("CARGO"))
        .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args([
            "build",
            "--locked",
            "-p",
            "pm-glsl",
            "--bin",
            "pm-glsl-compiler",
        ])
        .args(["--message-format=json"])
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|v| v["reason"] == "compiler-artifact" && v["target"]["name"] == "pm-glsl-compiler")
        .and_then(|v| v["executable"].as_str().map(Into::into))
        .expect("cargo did not report the GLSL compiler")
}
/// The real executable over real pipes, with a real engine child for each job.
#[test]
fn export_video_and_render_frames_reach_the_production_engine_job() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let compiler = glsl_compiler();
    let mut client = Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    client.tool(
        "create_project",
        json!({"name":"Synthetic export","width":320,"height":180,"fps":30,"duration":0.5}),
    );
    client.tool("start_session", json!({"prompt":"Synthetic export"}));
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"solid","layerType":"solid","name":"Solid"}]}),
    );
    // The width is a ceiling, as in Electron's snapshot: downscale large
    // compositions, but keep smaller ones on their original pixel grid.
    for (width, expected) in [(160, (160, 90)), (1920, (320, 180))] {
        let frames = client.rpc(
            "tools/call",
            json!({"name":"render_frames","arguments":{"times":[0],"width":width}}),
        );
        assert_eq!(frames["isError"], false, "{frames}");
        let image = &frames["content"][1];
        assert_eq!(image["mimeType"], "image/png");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image["data"].as_str().unwrap())
            .unwrap();
        let png = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        assert_eq!((png.info().width, png.info().height), expected);
    }
    // Full-HD compositions render at native 1920x1080 when requested instead of capping at 1280px.
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"width":1920,"height":1080}}]}),
    );
    let hd = client.rpc(
        "tools/call",
        json!({"name":"render_frames","arguments":{"times":[0],"width":1920}}),
    );
    assert_eq!(hd["isError"], false, "{hd}");
    let hd_bytes = base64::engine::general_purpose::STANDARD
        .decode(hd["content"][1]["data"].as_str().unwrap())
        .unwrap();
    let hd_png = png::Decoder::new(std::io::Cursor::new(hd_bytes))
        .read_info()
        .unwrap();
    assert_eq!((hd_png.info().width, hd_png.info().height), (1920, 1080));
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"width":320,"height":180}}]}),
    );
    let exported = client.tool("export_video", json!({"audio":false}));
    let path = std::path::Path::new(exported["path"].as_str().unwrap());
    assert!(path.starts_with(profile.join("exports")));
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[4..8], b"ftyp", "not an MP4 container");
}

/// Whatever the format, `replace` keeps the file it replaces in the export
/// archive, and without it a file already there is left alone.
#[test]
fn a_replaced_export_of_any_format_is_archived() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let exports = profile.join("exports");
    std::fs::create_dir_all(&exports).unwrap();
    let tone = root.path().join("tone.wav");
    std::fs::write(&tone, tone_wav()).unwrap();
    let compiler = glsl_compiler();
    let mut client = Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
    client.rpc("initialize", json!({}));
    client.tool(
        "create_project",
        json!({"name":"Film","width":160,"height":90,"fps":10,"duration":2}),
    );
    client.tool("start_session", json!({"prompt":"Export again"}));
    // Two tracks of one name: each has a stem of its own.
    for at in [0, 1] {
        client.tool("import_media_to_timeline", json!({"path":tone,"at":at}));
    }
    // The files of an earlier export, and hidden ones that are not an export's.
    let earlier = [
        "Film.wav", "Film.m4a", "Film.jpg", "Film.png", "Film.gif", "Film.mp4",
        "Film - tone.wav", "Film - tone 2.wav", "Film - tone.m4a", "Film - tone 2.m4a",
    ];
    let hidden = [".Film.wav", ".Film.png", ".Film - tone.wav"];
    for name in earlier.iter().chain(&hidden) {
        std::fs::write(exports.join(name), format!("earlier {name}")).unwrap();
    }
    let names = || {
        let mut names: Vec<_> = std::fs::read_dir(&exports)
            .unwrap()
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let before = names();
    let formats = [
        ("wav", "wav"), ("m4a", "m4a"), ("jpeg", "jpg"), ("png", "png"), ("gif", "gif"), ("mp4", "mp4"),
    ];
    let mut export = |format: &str, replace: bool| {
        let mut args = json!({"name":"Film","format":format,"replace":replace});
        match format {
            "wav" | "m4a" => args["stems"] = json!(replace),
            "jpeg" | "png" => args["at"] = json!(0),
            _ => {}
        }
        std::path::PathBuf::from(client.tool("export_video", args)["path"].as_str().unwrap())
    };
    for (format, extension) in formats {
        let fresh = export(format, false);
        assert_eq!(fresh, exports.join(format!("Film 2.{extension}")));
        std::fs::remove_file(fresh).unwrap();
    }
    assert_eq!(names(), before);
    for name in earlier {
        assert_eq!(std::fs::read_to_string(exports.join(name)).unwrap(), format!("earlier {name}"));
    }
    for (format, extension) in formats {
        assert_eq!(export(format, true), exports.join(format!("Film.{extension}")));
    }
    let archive = exports.join(".powermove-export-archive");
    let mut kept: Vec<_> = std::fs::read_dir(&archive)
        .unwrap()
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .collect();
    kept.sort();
    let mut wanted = earlier.map(|name| format!("earlier {name}"));
    wanted.sort();
    assert_eq!(kept, wanted);
    for name in earlier {
        assert!(!std::fs::read(exports.join(name)).unwrap().starts_with(b"earlier"), "{name}");
    }
    for name in hidden {
        assert_eq!(std::fs::read_to_string(exports.join(name)).unwrap(), format!("earlier {name}"));
    }
    std::fs::remove_dir_all(archive).unwrap();
    assert_eq!(names(), before, "an export left something behind");
    client.finish();
}

/// The pixel at the centre of a PNG, as RGB.
fn centre_of_png(bytes: &[u8]) -> [u8; 3] {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    let at = (info.height / 2) as usize * info.line_size
        + (info.width / 2) as usize * info.color_type.samples();
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}
/// An extension that wraps the `raster` service (it paints its text layers
/// itself) draws in a still and in an exported video of a project that has
/// no window, as it does when a window owns the project: the agent's host
/// answers the engine's override asks, a delivery from a realm of its own.
#[test]
fn a_raster_wrapper_draws_in_stills_and_exports_of_a_project_without_a_window() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let extension = profile.join("extensions/synthetic-wrap");
    std::fs::create_dir_all(&extension).unwrap();
    std::fs::write(
        extension.join("manifest.json"),
        json!({"id":"synthetic-wrap","name":"Wrap","version":"1.0.0","apiVersion":3}).to_string(),
    )
    .unwrap();
    std::fs::write(
        extension.join("index.ts"),
        "export default function(api: any){const base=api.services.get('raster');
           api.services.register('raster',(L: any,...rest: any[])=>{
             if(L.type!=='text')return base(L,...rest);
             const c=document.createElement('canvas');c.width=96;c.height=96;
             const x=c.getContext('2d');x.fillStyle='#00ff00';x.fillRect(0,0,96,96);
             return {cv:c,w:96,h:96,anchorX:48,anchorY:48}})}",
    )
    .unwrap();
    let compiler = glsl_compiler();
    let mut client = Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    client.tool(
        "create_project",
        json!({"name":"Synthetic wrap","width":320,"height":180,"fps":30,"duration":0.5}),
    );
    client.tool("start_session", json!({"prompt":"Synthetic wrap"}));
    client.tool(
        "apply_commands",
        // A new title is anchored at its own text's middle; the extension's
        // picture has its own anchor, so this layer has none.
        json!({"commands":[{"type":"add_layer","id":"title","layerType":"text","name":"Title",
            "content":{"text":"."},"properties":{"anchor.y":0}}]}),
    );
    let frames = client.rpc(
        "tools/call",
        json!({"name":"render_frames","arguments":{"times":[0],"width":320}}),
    );
    assert_eq!(frames["isError"], false, "{frames}");
    let still = base64::engine::general_purpose::STANDARD
        .decode(frames["content"][1]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(centre_of_png(&still), [0, 255, 0], "the still");

    let exported = client.tool("export_video", json!({"audio":false}));
    let video = std::path::Path::new(exported["path"].as_str().unwrap());
    let ffmpeg = std::env::var_os("PM_FFMPEG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap())
                .join("Library/Caches/powermove-engine/ffmpeg/out")
        })
        .join("bin/ffmpeg");
    let frame = root.path().join("frame.png");
    let status = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(video)
        .args(["-frames:v", "1"])
        .arg(&frame)
        .status()
        .unwrap();
    assert!(status.success());
    let [r, g, b] = centre_of_png(&std::fs::read(frame).unwrap());
    assert!(r < 40 && g > 215 && b < 40, "the video: {r} {g} {b}");
}

/// A project opened at launch starts its extensions, but the tool server
/// answers at once: it neither waits for them nor quits when they are slow.
#[test]
fn a_project_opened_at_launch_is_served_while_its_extensions_still_load() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let extension = profile.join("extensions/synthetic-slow");
    std::fs::create_dir_all(&extension).unwrap();
    std::fs::write(
        extension.join("manifest.json"),
        json!({"id":"synthetic-slow","name":"Slow","version":"1.0.0","apiVersion":3}).to_string(),
    )
    .unwrap();
    // Held and never released: the load settles only at the hold's limit.
    std::fs::write(
        extension.join("index.ts"),
        "export default function(api: any){api.readiness.hold()}",
    )
    .unwrap();
    let initialize = json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}});
    let saved = {
        let mut client = Client::new(&profile, None);
        client.rpc("initialize", initialize.clone());
        client.tool(
            "create_project",
            json!({"name":"Slow load","width":320,"height":180,"fps":30,"duration":0.5}),
        );
        client.tool("start_session", json!({"prompt":"Slow load"}));
        let saved = client.tool("save_project", json!({}))["path"]
            .as_str()
            .map(std::path::PathBuf::from)
            .unwrap();
        client.finish();
        saved
    };
    let started = std::time::Instant::now();
    let mut client = Client::new(&profile, Some(&saved));
    client.rpc("initialize", initialize);
    client.tool("start_session", json!({"prompt":"Slow load"}));
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "the tool server waited {:?} for the extensions",
        started.elapsed()
    );
}

/// A raster wrapper is more than an effect definition: it can measure hidden
/// DOM and rasterize detached text through the app's actual font registry.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "an extension has no page to measure in here yet")]
fn headless_raster_wrappers_have_base_text_and_real_dom_layout() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let extension = profile.join("extensions/synthetic-raster");
    std::fs::create_dir_all(&extension).unwrap();
    std::fs::write(
        extension.join("manifest.json"),
        json!({"id":"synthetic-raster","name":"Synthetic raster","version":"1.0.0","apiVersion":3})
            .to_string(),
    )
    .unwrap();
    std::fs::write(extension.join("index.ts"), r#"
        export default function activate(api: any) {
          const base = api.services.get('raster');
          const measure = document.createElement('div');
          Object.assign(measure.style, {position:'fixed',visibility:'hidden',width:'37px',height:'11px'});
          document.body.append(measure);
          api.services.register('raster', (layer: any, scale: number, time: number) => {
            if (layer.type !== 'text') return base(layer, scale, time);
            const full = base(layer, scale, time);
            const detached = base({...layer,id:'detached',d:{...layer.d,text:'I'}}, scale, time);
            if (!full?.cv || !detached?.cv || full.w <= detached.w || detached.w <= 0)
              throw Error('The base text renderer did not draw detached content');
            const rect = measure.getBoundingClientRect();
            if (rect.width !== 37 || rect.height !== 11) throw Error('Missing real DOM layout: '+JSON.stringify(rect));
            const cv = document.createElement('canvas'); cv.width=64; cv.height=64;
            const ctx = cv.getContext('2d'); ctx.fillStyle='#00ff00';
            ctx.fillRect(0,0,rect.width,rect.height);
            return {cv,w:64,h:64,anchorX:0,anchorY:0,key:'synthetic-measured'};
          });
        }
    "#).unwrap();
    let project = root.path().join("project.json");
    std::fs::write(&project, json!({
        "id":"synthetic","name":"Synthetic","compId":"root","w":320,"h":180,"fps":30,"dur":1,
        "bg":"#000000","assets":{},"comps":{},"layers":[{
            "id":"probe","type":"text","name":"Probe","from":0,"dur":1,"on":true,
            "fx":[],"masks":[],"p":{
                "position.x":{"v":160,"kf":[]},"position.y":{"v":90,"kf":[]},
                "scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"opacity":{"v":100,"kf":[]}},
            "d":{"text":"WWWW","font":"Helvetica","size":48,"weight":400,"align":"left","color":"#ffffff"}
        }]
    }).to_string()).unwrap();
    let compiler = glsl_compiler();
    let mut client = Client::with_env(
        &profile,
        Some(&project),
        &[("POWERMOVE_GLSL_COMPILER", &compiler)],
    );
    client.rpc("initialize", json!({}));
    client.tool("start_session", json!({"prompt":"Synthetic raster check"}));
    for time in [0., 0.1] {
        let reply = client.rpc(
            "tools/call",
            json!({"name":"render_frames","arguments":{"times":[time],"width":320}}),
        );
        assert_eq!(reply["isError"], false, "{reply}");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(reply["content"][1]["data"].as_str().unwrap())
            .unwrap();
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::ALPHA);
        let mut reader = decoder.read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgba).unwrap();
        let green = rgba[..info.buffer_size()]
            .chunks_exact(4)
            .filter(|p| p[0] < 2 && p[1] > 253 && p[2] < 2 && p[3] > 253)
            .count();
        assert_eq!(
            green,
            37 * 11,
            "The measured wrapper did not reach the rendered frame"
        );
    }
    // Delivery uses a frozen realm and a different hidden page. The wrapper
    // throws if either its fonts or its synchronous layout are unavailable.
    let exported = client.tool("export_video", json!({"audio":false}));
    assert!(
        std::fs::metadata(exported["path"].as_str().unwrap())
            .unwrap()
            .len()
            > 0
    );
}

/// One second of tone, then one of silence.
fn tone_wav() -> Vec<u8> {
    let rate = 8000u32;
    let mut samples = vec![];
    for i in 0..rate {
        let tone = (i as f64 * 0.2).sin() * 0.5 * 32767.;
        samples.extend_from_slice(&(tone as i16).to_le_bytes());
    }
    samples.resize(samples.len() * 2, 0);
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    for field in [16u32, 1 | 1 << 16, rate, rate * 2, 2 | 16 << 16] {
        wav.extend_from_slice(&field.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(&samples);
    wav
}
/// Real files over real pipes into the kernel's durable media.
#[test]
fn import_media_retains_bytes_places_layers_and_replaces_in_place() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let audio = root.path().join("tone.wav");
    std::fs::write(&audio, tone_wav()).unwrap();
    let mut client = Client::new(&profile, None);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    client.tool(
        "create_project",
        json!({"name":"Synthetic import","width":320,"height":180,"fps":30,"duration":4}),
    );
    client.tool("start_session", json!({"prompt":"Synthetic import"}));
    let refused = client.rpc(
        "tools/call",
        json!({"name":"import_media","arguments":{"path":audio,"expectedFingerprint":"v2:0:none"}}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    let imported = client.tool("import_media", json!({"path":audio}));
    assert_eq!(imported["status"], "imported", "{imported}");
    assert_eq!(imported["persisted"], true);
    let asset = imported["assetId"].as_str().unwrap().to_owned();
    let fingerprint = imported["fingerprint"].as_str().unwrap().to_owned();
    assert!(fingerprint.starts_with("v2:"), "{fingerprint}");
    std::fs::remove_file(&audio).unwrap();
    let listed = client.tool("list_media", json!({"assetId":asset}));
    let row = &listed["assets"][0];
    assert_eq!(row["status"], "available", "{listed}");
    assert_eq!(row["fingerprint"], fingerprint);
    assert_eq!(row["kind"], "audio");
    assert_eq!(row["duration"], 2.0);
    let probe = client.rpc(
        "tools/call",
        json!({"name":"probe_media","arguments":{"assetId":asset}}),
    );
    assert_eq!(probe["isError"], false, "{probe}");
    std::fs::write(&audio, tone_wav()).unwrap();
    let again = client.tool("import_media", json!({"path":audio}));
    assert_eq!(again["status"], "already_imported", "{again}");
    assert_eq!(again["assetId"], asset);
    let placed = client.tool("import_media_to_timeline", json!({"path":audio,"at":1}));
    let layer = placed["layerId"].as_str().expect("placed layer").to_owned();
    assert_eq!(placed["assetId"], asset);
    let state = client.tool("get_timeline", json!({}));
    assert!(state.to_string().contains(&layer), "{state}");
    let mut longer = tone_wav();
    longer.push(0);
    longer.push(0);
    std::fs::write(&audio, longer).unwrap();
    let replaced = client.tool("replace_media", json!({"assetId":asset,"path":audio}));
    assert_eq!(replaced["status"], "replaced", "{replaced}");
    assert_eq!(replaced["assetId"], asset);
    assert_ne!(replaced["fingerprint"], fingerprint);
    let mismatched = root.path().join("still.png");
    std::fs::write(&mismatched, b"not really a png").unwrap();
    let wrong = client.rpc(
        "tools/call",
        json!({"name":"replace_media","arguments":{"assetId":asset,"path":mismatched}}),
    );
    assert_eq!(wrong["isError"], true, "{wrong}");
    client.tool("finish_session", json!({"commit":true}));
}
/// A real audio file through the app's media tools: measured, not modelled.
/// A numbered still, `w`×`h`, all of level `v` (8-bit RGB PNG).
fn numbered_png(path: &std::path::Path, w: u32, h: u32, v: u8) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![v; (w * h * 3) as usize])
        .unwrap();
}
/// An agent imports an image sequence as a person does with File ▸ Import
/// Image Sequence: a folder or its first frame, with the frame rate the
/// sheet asks for. It becomes one clip read in place (its numbered files
/// at their rate, a missing number named), placed like any clip; another
/// size in the run is refused as the sheet refuses it.
#[test]
fn import_media_takes_an_image_sequence_with_its_frame_rate() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let renders = root.path().join("renders");
    std::fs::create_dir_all(&renders).unwrap();
    for n in [1, 2, 3, 5] {
        numbered_png(
            &renders.join(format!("shot.{n:04}.png")),
            64,
            36,
            40 * n as u8,
        );
    }
    std::fs::write(renders.join("notes.txt"), b"not a frame").unwrap();
    let mut client = Client::new(&profile, None);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    client.tool(
        "create_project",
        json!({"name":"Synthetic sequence","width":64,"height":36,"fps":24,"duration":4}),
    );
    client.tool("start_session", json!({"prompt":"Synthetic sequence"}));
    // The folder, at 23.976.
    let imported = client.tool(
        "import_media",
        json!({"path":renders,"sequence":{"fps":23.976}}),
    );
    assert_eq!(imported["status"], "imported", "{imported}");
    assert_eq!(imported["name"], "shot.[0001-0005].png");
    assert_eq!(imported["missing"], "frame 4 missing");
    let asset = imported["assetId"].as_str().unwrap().to_owned();
    let listed = client.tool("list_media", json!({"assetId":asset}));
    let row = &listed["assets"][0];
    assert_eq!(row["kind"], "video", "{listed}");
    assert_eq!(row["status"], "available", "{listed}");
    // Five numbers (one missing) at 24000/1001.
    let duration = row["duration"].as_f64().unwrap_or_default();
    assert!((duration - 5.0 * 1001.0 / 24000.0).abs() < 1e-6, "{row}");
    assert_eq!(
        (row["width"].as_f64(), row["height"].as_f64()),
        (Some(64.0), Some(36.0)),
        "{row}"
    );
    // Its first frame, at 12, placed on the timeline.
    let placed = client.tool(
        "import_media_to_timeline",
        json!({"path":renders.join("shot.0001.png"),"sequence":{"fps":12},"at":0}),
    );
    assert_eq!(placed["status"], "imported", "{placed}");
    assert!(placed["layerId"].is_string(), "{placed}");
    // Another size in the run, and a rate the sheet does not offer.
    numbered_png(&renders.join("shot.0004.png"), 32, 32, 160);
    let refused = client.rpc(
        "tools/call",
        json!({"name":"import_media","arguments":{"path":renders,"sequence":{"fps":24}}}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("shot.0004.png is 32×32"),
        "{refused}"
    );
    let rate = client.rpc(
        "tools/call",
        json!({"name":"import_media","arguments":{"path":renders,"sequence":{"fps":0}}}),
    );
    assert_eq!(rate["isError"], true, "{rate}");
}
/// An agent imports what a person imports with Import Media: a 10-bit DPX
/// film scan, a TGA with alpha and a 16-bit Photoshop document, each drawn
/// in the agent's own still.
#[test]
fn import_media_takes_dpx_tga_and_photoshop_documents() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    // Large enough (over 128 KiB) for the probe that reads beside the hash.
    let (w, h) = (640u16, 360u16);
    let pixels = usize::from(w) * usize::from(h);
    // 10-bit codes 1000, 500, 100 from 16-bit samples that hold them exactly.
    let raw = root.path().join("scan.rgb48");
    let codes = [1000u16, 500, 100].map(|c| c << 6 | c >> 4);
    std::fs::write(&raw, codes.map(u16::to_le_bytes).concat().repeat(pixels)).unwrap();
    let scan = root.path().join("scan.dpx");
    let ffmpeg = std::env::var_os("PM_FFMPEG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap())
                .join("Library/Caches/powermove-engine/ffmpeg/out")
        })
        .join("bin/ffmpeg");
    let status = Command::new(ffmpeg)
        .args([
            "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb48le", "-s", "640x360",
        ])
        .arg("-i")
        .arg(&raw)
        .args(["-frames:v", "1", "-pix_fmt", "gbrp10le"])
        .arg(&scan)
        .status()
        .unwrap();
    assert!(status.success());
    // Some versions of FFmpeg call every scan linear: this one's header says
    // nothing about its transfer and colours.
    let mut header = std::fs::read(&scan).unwrap();
    header[801..803].fill(0);
    std::fs::write(&scan, header).unwrap();
    // Teal at half alpha, top row first.
    let mut tga = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    tga.extend(w.to_le_bytes());
    tga.extend(h.to_le_bytes());
    tga.extend([32, 0x28]);
    tga.extend([170, 180, 20, 128].repeat(pixels));
    let matte = root.path().join("matte.tga");
    std::fs::write(&matte, tga).unwrap();
    // Purple, 16 bits per sample.
    let mut psd = b"8BPS\0\x01\0\0\0\0\0\0\0\x03".to_vec();
    psd.extend(u32::from(h).to_be_bytes());
    psd.extend(u32::from(w).to_be_bytes());
    psd.extend([0, 16, 0, 3]);
    psd.extend([0; 14]);
    for v in [0x7f33u16, 0x2a11, 0xc8ee] {
        psd.extend(v.to_be_bytes().repeat(pixels));
    }
    let plate = root.path().join("plate.psd");
    std::fs::write(&plate, psd).unwrap();
    let compiler = glsl_compiler();
    let mut client = Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    for (path, want) in [
        (&scan, [249, 125, 25]),
        // Over the project's black.
        (&matte, [10, 90, 85]),
        (&plate, [127, 42, 200]),
    ] {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        client.tool(
            "create_project",
            json!({"name":format!("Synthetic {name}"),"width":640,"height":360,"fps":24,"duration":1}),
        );
        client.tool(
            "start_session",
            json!({"prompt":format!("Synthetic {name}")}),
        );
        let placed = client.tool("import_media_to_timeline", json!({"path":path,"at":0}));
        assert_eq!(placed["status"], "imported", "{name}: {placed}");
        let listed = client.tool("list_media", json!({"assetId":placed["assetId"]}));
        let row = &listed["assets"][0];
        assert_eq!(
            (
                row["kind"].as_str(),
                row["width"].as_f64(),
                row["height"].as_f64()
            ),
            (Some("image"), Some(640.0), Some(360.0)),
            "{name}: {row}"
        );
        let frames = client.rpc(
            "tools/call",
            json!({"name":"render_frames","arguments":{"times":[0],"width":320}}),
        );
        assert_eq!(frames["isError"], false, "{name}: {frames}");
        let still = base64::engine::general_purpose::STANDARD
            .decode(frames["content"][1]["data"].as_str().unwrap())
            .unwrap();
        let got = centre_of_png(&still);
        assert!(
            got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 1),
            "{name}: {got:?} vs {want:?}"
        );
        client.tool("finish_session", json!({"commit":true}));
    }
}
#[test]
fn media_tools_measure_a_linked_original() {
    let root = tempfile::tempdir().unwrap();
    let audio = root.path().join("tone.wav");
    std::fs::write(&audio, tone_wav()).unwrap();
    let project = json!({"id":"synthetic","name":"Synthetic media","compId":"c","w":320,"h":180,
        "fps":30,"dur":2,"bg":"#000000","comps":{},"layers":[],"params":{},"markers":[],
        "assets":{"tone":{"id":"tone","kind":"audio","name":"Tone","sourcePath":audio}}});
    let path = root.path().join("project.json");
    std::fs::write(&path, project.to_string()).unwrap();
    let mut client = Client::new(&root.path().join("profile"), Some(&path));
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    client.tool("start_session", json!({"prompt":"Synthetic media"}));
    let probe = client.rpc(
        "tools/call",
        json!({"name":"probe_media","arguments":{"assetId":"tone"}}),
    );
    assert_eq!(probe["isError"], false, "{probe}");
    let text = probe["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("8000"), "{text}");
    let wave = client.rpc(
        "tools/call",
        json!({"name":"media_waveform","arguments":{"assetId":"tone"}}),
    );
    assert_eq!(wave["isError"], false, "{wave}");
    let measured: Value =
        serde_json::from_str(wave["content"][0]["text"].as_str().unwrap()).unwrap();
    let silence = &measured["silences"][0];
    assert!(
        (silence[0].as_f64().unwrap() - 1.).abs() < 0.05,
        "{measured}"
    );
}

/// Each tool either reaches a body or refuses with the documented reason. The
/// table in docs/native/mcp.md is the list of refusals, in both directions.
#[test]
fn every_catalog_tool_has_a_body_or_a_documented_refusal() {
    let docs = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/native/mcp.md"),
    )
    .unwrap();
    let section = docs
        .split("<!-- refused-tools -->")
        .nth(1)
        .expect("refusal table markers");
    let documented = section
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .flat_map(|line| line.split('|').next())
        .flat_map(|tools| tools.split(", "))
        .map(|tool| tool.trim().trim_matches('`').to_owned())
        .filter(|tool| !tool.is_empty())
        .collect::<std::collections::BTreeSet<_>>();
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let mut client = Client::new(&profile, None);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    client.tool("create_project", json!({"name":"Synthetic catalog"}));
    client.tool("start_session", json!({"prompt":"Synthetic catalog"}));
    let mut refused = std::collections::BTreeSet::new();
    for tool in pm_mcp::catalog::names() {
        if matches!(
            tool.as_str(),
            "start_session"
                | "finish_session"
                | "export_video"
                | "render_frames"
                | "panel_begin"
                | "panel_build"
        ) {
            continue;
        }
        // These two validate their arguments ahead of the capability check.
        let arguments = match tool.as_str() {
            "thread_read" => json!({"threadId":"none"}),
            "fork_builtin_extension" => json!({"id":"timeline"}),
            "publish_extensions" => json!({"extensions":[]}),
            _ => json!({}),
        };
        let reply = client.rpc("tools/call", json!({"name":tool,"arguments":arguments}));
        let text = reply["content"][0]["text"].as_str().unwrap_or_default();
        if text.starts_with("Not available in this build") {
            assert!(text.len() > 40, "{tool} refuses without a reason: {text}");
            refused.insert(tool);
        }
    }
    assert_eq!(refused, documented);
}

struct MockGuiTool {
    tag: &'static str,
}
impl pm_mcp::transport::ToolConnection for MockGuiTool {
    fn list(&mut self) -> pm_mcp::Result<Value> {
        Ok(json!(pm_mcp::catalog::served_tools()))
    }
    fn invoke(&mut self, name: &str, _args: Value) -> pm_mcp::Result<Value> {
        Ok(pm_mcp::success(json!({
            "source": self.tag,
            "tool": name,
        })))
    }
    fn disconnect(&mut self) -> pm_mcp::Result<()> {
        Ok(())
    }
}

#[test]
fn idle_mcp_does_not_lock_library_and_proxies_when_app_starts() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();

    let mut client = Client::new(&profile, None);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    let tools = client.rpc("tools/list", json!({}));
    assert_eq!(tools["tools"], pm_mcp::script::listing());

    // Idle MCP must hold neither store/library.lock nor mcp/connection.json.
    assert!(
        !profile.join("store/library.lock").exists(),
        "idle MCP created store/library.lock before any tool call"
    );
    assert!(
        !profile.join("mcp/connection.json").exists(),
        "idle MCP published mcp/connection.json before any tool call"
    );

    // GUI app launches later: attaches library.lock cleanly and starts its app-role bridge.
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let attach = actor
        .handle()
        .shell(pm_kernel::session::ShellCall::AttachLibrary {
            profile: profile.clone(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait();
    assert!(
        matches!(
            attach,
            Some(Ok(pm_kernel::session::ShellReply::Library(
                pm_kernel::locks::OpenDecision::Writable
            )))
        ),
        "GUI app failed to attach library while MCP was idle: {attach:?}"
    );
    let mut app_server =
        pm_mcp::transport::LoopbackServer::start_with(&profile, || MockGuiTool { tag: "gui-app" })
            .unwrap();

    // First tool call on the already-running MCP process transparently proxies to the GUI app.
    let reply = client.tool("list_projects", json!({}));
    assert_eq!(reply["source"], "gui-app");
    assert_eq!(reply["tool"], "list_projects");

    client.finish();
    assert!(profile.join("mcp/connection.json").exists());
    app_server.shutdown();
    let _ = actor
        .handle()
        .shell(pm_kernel::session::ShellCall::ReleaseLibrary)
        .wait();
    actor.shutdown();
}

#[test]
fn active_headless_mcp_hands_off_library_lock_to_app_and_continues_as_proxy() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();

    let mut client = Client::new(&profile, None);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    // Clients keep the first list they get (listChanged is false), so it must
    // not change when a host attaches or hands off.
    let idle = client.rpc("tools/list", json!({}));
    assert_eq!(idle["tools"][0]["name"], "run_script");
    let created = client.tool("create_project", json!({"name": "Before GUI handoff"}));
    assert!(created["projectId"].is_string(), "{created}");
    assert_eq!(client.rpc("tools/list", json!({})), idle);

    // Active headless MCP holds library.lock and advertises role = "mcp-headless".
    assert!(profile.join("store/library.lock").exists());
    let descriptor: Value =
        serde_json::from_slice(&std::fs::read(profile.join("mcp/connection.json")).unwrap())
            .unwrap();
    assert_eq!(descriptor["role"], "mcp-headless", "{descriptor}");

    // A raw attach without handoff sees the library as locked.
    let probe = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let locked = probe
        .handle()
        .shell(pm_kernel::session::ShellCall::AttachLibrary {
            profile: profile.clone(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait();
    assert!(
        matches!(
            locked,
            Some(Ok(pm_kernel::session::ShellReply::Library(
                pm_kernel::locks::OpenDecision::AsCopy(pm_kernel::locks::CopyReason::Locked)
            )))
        ),
        "expected Locked before handoff: {locked:?}"
    );

    // GUI app requests handoff, attaches library.lock cleanly, and binds its app-role bridge.
    let outcome =
        pm_mcp::transport::request_headless_handoff(
            &profile,
            Duration::from_secs(5),
            pm_mcp::transport::HANDOFF_WAIT,
            || {},
        )
        .unwrap();
    assert_eq!(outcome, pm_mcp::transport::HandoffOutcome::HandedOff);
    assert!(
        !profile.join("mcp/connection.json").exists(),
        "headless descriptor should be removed on handoff"
    );
    assert_eq!(client.rpc("tools/list", json!({})), idle);

    let attached = probe
        .handle()
        .shell(pm_kernel::session::ShellCall::AttachLibrary {
            profile: profile.clone(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait();
    assert!(
        matches!(
            attached,
            Some(Ok(pm_kernel::session::ShellReply::Library(
                pm_kernel::locks::OpenDecision::Writable
            )))
        ),
        "GUI app failed to attach after handoff: {attached:?}"
    );

    let mut app_server = pm_mcp::transport::LoopbackServer::start_with(&profile, || MockGuiTool {
        tag: "gui-after-handoff",
    })
    .unwrap();

    // The app may show another project: an edit isn't sent there unasked.
    let edit = json!({"name":"run_script","arguments":{"code":"1"}});
    let refused = client.rpc("tools/call", edit.clone());
    assert!(refused["isError"] == true && refused.to_string().contains("was not sent"), "{refused}");
    // Nor is one sent before that answer was read.
    let again = client.rpc("tools/call", edit.clone());
    assert!(again["isError"] == true && again.to_string().contains("was not sent"), "{again}");
    // Reading what a script can use needs no project.
    let types = json!({"name":"run_script","arguments":{"types":["overview"]}});
    assert_eq!(client.rpc("tools/call", types)["isError"], false);
    // Once a project is open, edits reach it.
    assert_eq!(client.tool("open_project", json!({"projectId":"p"}))["tool"], "open_project");
    assert_eq!(client.rpc("tools/call", edit)["isError"], false);
    // The same MCP stdio session continues seamlessly by proxying to the GUI app.
    let reply = client.tool("list_projects", json!({}));
    assert_eq!(reply["source"], "gui-after-handoff");
    assert_eq!(reply["tool"], "list_projects");

    // Closing the handed-off MCP session exits cleanly without disturbing the GUI descriptor.
    client.finish();
    assert!(profile.join("mcp/connection.json").exists());
    app_server.shutdown();
    let _ = probe
        .handle()
        .shell(pm_kernel::session::ShellCall::ReleaseLibrary)
        .wait();
    probe.shutdown();
}

/// A client that connects while the app is open keeps working once it quits.
#[test]
fn a_client_that_joined_the_app_goes_on_by_itself_after_the_app_closes() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let serve = || {
        pm_mcp::transport::LoopbackServer::start_with(&profile, || MockGuiTool { tag: "gui-app" })
            .unwrap()
    };
    let mut app = serve();
    let mut client = Client::new(&profile, None);
    client.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    let tools = client.rpc("tools/list", json!({}));
    assert_eq!(client.tool("list_projects", json!({}))["source"], "gui-app");

    app.shutdown();
    // An edit would reach a host that never had this client's project.
    let refused = client.rpc(
        "tools/call",
        json!({"name":"apply_commands","arguments":{"commands":[]}}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(refused.to_string().contains("was not sent"), "{refused}");
    // The next call is served by this process, with the same tools.
    let created = client.tool("create_project", json!({"name":"After the app"}));
    assert!(created["projectId"].is_string(), "{created}");
    assert_eq!(client.rpc("tools/list", json!({})), tools);
    client.finish();

    // Reading the library needs no warning, and a closed app no goodbye.
    let mut app = serve();
    let mut reader = Client::new(&profile, None);
    let mut idle = Client::new(&profile, None);
    for client in [&mut reader, &mut idle] {
        client.rpc("initialize", json!({}));
        assert_eq!(client.tool("list_projects", json!({}))["source"], "gui-app");
    }
    app.shutdown();
    assert!(reader.tool("list_projects", json!({}))["projects"].is_array());
    reader.finish();
    idle.finish();
}

/// An agent run belongs to the app that started it: without that app its tool
/// server ends, and never takes the library for itself.
#[test]
fn an_agent_runs_helper_never_becomes_the_host() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let status = Command::new(env!("CARGO_BIN_EXE_powermove-native"))
        .args(["--powermove-mcp", "--agent-run", "synthetic", "--profile"])
        .arg(&profile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
    assert!(!profile.join("store/library.lock").exists());
}

/// A cancelled agent's helper ends at its first signal even while the app
/// works on its call, so the app sees its client go and halts the script.
#[test]
fn a_signal_ends_a_helper_whose_call_the_app_is_running() {
    struct Busy(mpsc::Sender<()>);
    impl pm_mcp::transport::ToolConnection for Busy {
        fn list(&mut self) -> pm_mcp::Result<Value> {
            Ok(json!([]))
        }
        fn invoke(&mut self, _: &str, _: Value) -> pm_mcp::Result<Value> {
            let _ = self.0.send(());
            std::thread::sleep(Duration::from_secs(4));
            Ok(pm_mcp::success(json!({})))
        }
        fn disconnect(&mut self) -> pm_mcp::Result<()> {
            Ok(())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let (tx, started) = mpsc::channel();
    let _app =
        pm_mcp::transport::LoopbackServer::start_with(&profile, move || Busy(tx.clone())).unwrap();
    let mut client = Client::new(&profile, None);
    client.rpc("initialize", json!({}));
    writeln!(
        client.input.as_mut().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"run_script","arguments":{}}})
    )
    .unwrap();
    started.recv_timeout(Duration::from_secs(20)).unwrap();
    let signalled = std::time::Instant::now();
    let pid = client.child.id().to_string();
    assert!(Command::new("/bin/kill").args(["-TERM", &pid]).status().unwrap().success());
    client.child.wait().unwrap();
    assert!(signalled.elapsed() < Duration::from_secs(2), "{:?}", signalled.elapsed());
}

/// The same for a helper the app hasn't answered yet: nothing of its own needs
/// closing, so it doesn't wait for the app either.
#[test]
fn a_signal_ends_a_helper_waiting_for_an_app_that_stopped_answering() {
    struct Stuck(mpsc::Sender<()>);
    impl pm_mcp::transport::ToolConnection for Stuck {
        fn list(&mut self) -> pm_mcp::Result<Value> {
            let _ = self.0.send(());
            std::thread::sleep(Duration::from_secs(4));
            Ok(json!([]))
        }
        fn invoke(&mut self, _: &str, _: Value) -> pm_mcp::Result<Value> {
            Ok(pm_mcp::success(json!({})))
        }
        fn disconnect(&mut self) -> pm_mcp::Result<()> {
            Ok(())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let (tx, started) = mpsc::channel();
    let _app =
        pm_mcp::transport::LoopbackServer::start_with(&profile, move || Stuck(tx.clone())).unwrap();
    let mut client = Client::new(&profile, None);
    client.rpc("initialize", json!({}));
    client.tool("list_projects", json!({}));
    writeln!(
        client.input.as_mut().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":9,"method":"tools/list","params":{}})
    )
    .unwrap();
    started.recv_timeout(Duration::from_secs(20)).unwrap();
    let signalled = std::time::Instant::now();
    let pid = client.child.id().to_string();
    assert!(Command::new("/bin/kill").args(["-TERM", &pid]).status().unwrap().success());
    client.child.wait().unwrap();
    assert!(signalled.elapsed() < Duration::from_secs(2), "{:?}", signalled.elapsed());
}

/// A client that died mid-script (its input ended and nobody reads its output)
/// stops the script, which rolls back, instead of running it to its end.
#[test]
fn a_helper_whose_client_is_gone_stops_its_script() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let mut child = Command::new(env!("CARGO_BIN_EXE_powermove-native"))
        .args(["--powermove-mcp", "--profile"])
        .arg(&profile)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    // Read here, not on a thread as `Client` does: closing it is the point.
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |id: u64, method: &str, params: Value| {
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
    };
    let mut answer = || {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    };
    send(1, "initialize", json!({}));
    answer();
    send(2, "tools/call", json!({"name":"create_project","arguments":{"name":"Left"}}));
    let created = answer();
    let created: Value = serde_json::from_str(created["content"][0]["text"].as_str().unwrap()).unwrap();
    send(3, "tools/call", json!({"name":"start_session","arguments":{"prompt":"Edit"}}));
    assert_eq!(answer()["isError"], false);
    let script = |then: &str| {
        json!({"name":"run_script","arguments":{"timeoutSeconds":120,"script":format!(
            "await pm.layers.add('solid', {{ name: 'Kept no more' }}); {then} return (await pm.layers.list()).length"
        )}})
    };
    send(4, "tools/call", script("const end = Date.now() + 100000; while (Date.now() < end) await pm.project.state();"));
    std::thread::sleep(Duration::from_secs(2));
    assert!(output.buffer().is_empty());
    // SAFETY: a poll of one descriptor this test holds open.
    let answered = unsafe {
        use std::os::fd::AsRawFd as _;
        let mut poll = libc::pollfd { fd: output.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        libc::poll(&raw mut poll, 1, 0)
    };
    assert_eq!(answered, 0, "the script ended before its client left");
    drop(input);
    drop(output);
    let left = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() && left.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let stopped = child.try_wait().unwrap().is_some();
    let _ = child.kill();
    let _ = child.wait();
    assert!(stopped, "the script ran on without its client");

    let mut client = Client::new(&profile, None);
    client.rpc("initialize", json!({}));
    let opened = client.tool("open_project", json!({"projectId":created["projectId"]}));
    assert_ne!(opened["recoveryRequired"], true, "{opened}");
    client.tool("start_session", json!({"prompt":"Look"}));
    // The same script finds only its own layer, so it does edit.
    let layers = client.tool("run_script", script("")["arguments"].clone());
    assert_eq!(layers["value"], 1, "{layers}");
    client.finish();
}

/// A helper that finishes an export its client left behind keeps the library,
/// and says so to an app that asks, until the file is done.
#[test]
fn a_last_export_keeps_the_library_until_it_is_done() {
    use pm_mcp::transport::{HandoffOutcome, request_headless_handoff};
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let compiler = glsl_compiler();
    let mut client = Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
    client.rpc("initialize", json!({}));
    client.tool(
        "create_project",
        json!({"name":"Last export","width":1920,"height":1080,"fps":30,"duration":15}),
    );
    client.tool("start_session", json!({"prompt":"Export"}));
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"solid","layerType":"solid","name":"Solid"}]}),
    );
    client.tool("export_video", json!({"audio":false,"wait":false}));
    client.input.take();
    // Its server ends first; the export goes on.
    let left = std::time::Instant::now();
    while profile.join("mcp/connection.json").exists() {
        assert!(left.elapsed() < Duration::from_secs(20), "the helper still listens");
        std::thread::sleep(Duration::from_millis(10));
    }
    let ask = |busy| request_headless_handoff(&profile, Duration::from_secs(5), busy, || {}).unwrap();
    let first = ask(Duration::from_millis(100));
    // Not before its export ended, which it says the reason of if that failed.
    let working = client.child.try_wait().unwrap().is_none();
    assert_eq!(
        first,
        HandoffOutcome::StillWorking,
        "after {:?}; the helper still ran: {working}; files: {:?}",
        left.elapsed(),
        std::fs::read_dir(profile.join("exports")).map(|files| files.count()),
    );
    assert_ne!(ask(Duration::from_secs(120)), HandoffOutcome::StillWorking);
    assert!(client.child.wait().unwrap().success());
    let files: Vec<_> = std::fs::read_dir(profile.join("exports"))
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    let [file] = &files[..] else { panic!("{files:?}") };
    assert_eq!(&std::fs::read(file).unwrap()[4..8], b"ftyp", "not an MP4 container");
}

/// An export that a script starts once the app has asked for the library is
/// waited for like one that was already running.
#[test]
fn an_export_started_during_the_handoff_is_finished_first() {
    use pm_mcp::transport::{HandoffOutcome, request_headless_handoff};
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let compiler = glsl_compiler();
    let mut client = Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
    client.rpc("initialize", json!({}));
    client.tool(
        "create_project",
        json!({"name":"Late export","width":1920,"height":1080,"fps":30,"duration":15}),
    );
    client.tool("start_session", json!({"prompt":"Work"}));
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"solid","layerType":"solid","name":"Solid"}]}),
    );
    std::thread::scope(|scope| {
        let ran = scope.spawn(|| {
            client.tool(
                "run_script",
                json!({"timeoutSeconds":60,"script":
                    "const end = Date.now() + 3000; while (Date.now() < end) await pm.project.state(); return await pm.exports.video({ audio: false, wait: false });"}),
            )
        });
        std::thread::sleep(Duration::from_secs(1));
        let outcome = request_headless_handoff(
            &profile,
            Duration::from_secs(5),
            Duration::from_secs(60),
            || {},
        );
        assert_eq!(outcome.unwrap(), HandoffOutcome::HandedOff);
        // The library is free: the file is there, whole.
        let files: Vec<_> = std::fs::read_dir(profile.join("exports"))
            .map(|files| files.map(|file| file.unwrap().path()).collect())
            .unwrap_or_default();
        let [file] = &files[..] else { panic!("{files:?}") };
        assert_eq!(file.extension().unwrap(), "mp4", "{file:?}");
        assert_eq!(&std::fs::read(file).unwrap()[4..8], b"ftyp", "not an MP4 container");
        ran.join().unwrap();
    });
    client.finish();
}

/// The person has the app stop an agent's task: its script rolls back, its
/// exports leave no file, and the agent goes on with the app.
#[test]
fn a_stopped_task_lets_go_of_the_library_and_the_agent_stays() {
    use pm_mcp::transport::{HandoffOutcome, request_headless_handoff, stop_headless_host};
    let compiler = glsl_compiler();
    let begin = || {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let mut client =
            Client::with_env(&profile, None, &[("POWERMOVE_GLSL_COMPILER", &compiler)]);
        client.rpc("initialize", json!({}));
        let id = client.tool(
            "create_project",
            json!({"name":"Stopped","width":1920,"height":1080,"fps":30,"duration":120}),
        )["projectId"]
            .clone();
        client.tool("start_session", json!({"prompt":"Work"}));
        (root, profile, client, id)
    };
    // As the app does: it waits on one thread, and is told to stop on another.
    let take = |profile: &std::path::Path| {
        std::thread::scope(|scope| {
            let asked = scope.spawn(|| {
                request_headless_handoff(
                    profile,
                    Duration::from_secs(5),
                    Duration::from_secs(60),
                    || {},
                )
                .unwrap()
            });
            std::thread::sleep(Duration::from_millis(1500));
            assert!(!asked.is_finished(), "nothing was in the way");
            let began = std::time::Instant::now();
            stop_headless_host(profile, Duration::from_secs(30));
            assert_eq!(asked.join().unwrap(), HandoffOutcome::HandedOff);
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "it wasn't told to stop"
            );
        });
    };
    let layers = json!({"script":"return (await pm.layers.list()).length"});

    let (_script, profile, mut client, project) = begin();
    std::thread::scope(|scope| {
        let client = &mut client;
        let ran = scope.spawn(move || {
            client.rpc(
                "tools/call",
                json!({"name":"run_script","arguments":{"timeoutSeconds":120,"script":
                    "await pm.layers.add('solid', { name: 'Undone' }); const end = Date.now() + 100000; while (Date.now() < end) await pm.project.state();"}}),
            )
        });
        std::thread::sleep(Duration::from_secs(2));
        take(&profile);
        let ran = ran.join().unwrap();
        assert!(
            ran["isError"] == true && ran.to_string().contains("rolled back"),
            "{ran}"
        );
    });
    // The same helper goes on, here as the host again.
    client.tool("open_project", json!({"projectId":project}));
    client.tool("start_session", json!({"prompt":"Look"}));
    assert_eq!(client.tool("run_script", layers)["value"], 0);
    client.finish();

    let (_export, profile, mut client, _) = begin();
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"solid","layerType":"solid","name":"Solid"}]}),
    );
    client.tool("export_video", json!({"audio":false,"wait":false}));
    take(&profile);
    let files = std::fs::read_dir(profile.join("exports")).map_or(0, |files| files.count());
    assert_eq!(files, 0, "a cancelled export left a file");
    assert_eq!(
        client.tool("list_projects", json!({}))["projects"][0]["name"],
        "Stopped"
    );
    client.finish();

    // Two exports sent together: the second doesn't take the first one's place.
    let (_both, profile, mut client, _) = begin();
    client.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"solid","layerType":"solid","name":"Solid"}]}),
    );
    let calls: String = [101, 102]
        .map(|id| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":"export_video","arguments":{"audio":false}}})
            .to_string()
                + "\n"
        })
        .concat();
    client.input.as_mut().unwrap().write_all(calls.as_bytes()).unwrap();
    take(&profile);
    for id in [101, 102] {
        let line = client.output.recv_timeout(Duration::from_secs(30)).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], id);
        assert_eq!(answer["result"]["isError"], true, "{answer}");
    }
    let files = std::fs::read_dir(profile.join("exports")).map_or(0, |files| files.count());
    assert_eq!(files, 0, "a cancelled export left a file");
    client.finish();
}

/// Two agents share a helper: opening the app, or the first one leaving,
/// waits for the second one's script. The person's Stop reaches it, and so
/// does a signal to the helper, whose sender won't wait.
#[test]
fn a_second_agents_script_is_finished_or_stopped_like_the_firsts() {
    use pm_mcp::transport::{HandoffOutcome, request_headless_handoff, stop_headless_host};
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Then {
        AppOpens,
        Stopped,
        FirstLeaves,
        FirstIsEnded,
    }
    let case = |then: Then| {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let mut first = Client::new(&profile, None);
        first.rpc("initialize", json!({}));
        let project = first.tool("create_project", json!({"name":"Shared"}))["projectId"].clone();
        let mut second = Client::new(&profile, None);
        second.rpc("initialize", json!({}));
        second.tool("open_project", json!({"projectId":project}));
        second.tool("start_session", json!({"prompt":"Work"}));
        let halts = matches!(then, Then::Stopped | Then::FirstIsEnded);
        let seconds = if halts { 100 } else { 8 };
        let script = format!(
            "await pm.layers.add('solid', {{ name: 'Second' }}); const end = Date.now() + {seconds}000; while (Date.now() < end) await pm.project.state(); return 'whole';"
        );
        std::thread::scope(|scope| {
            let second = &mut second;
            let ran = scope.spawn(move || {
                second.rpc(
                    "tools/call",
                    json!({"name":"run_script","arguments":{"timeoutSeconds":120,"script":script}}),
                )
            });
            std::thread::sleep(Duration::from_secs(1));
            let ask = || {
                request_headless_handoff(&profile, Duration::from_secs(5), Duration::from_secs(60), || {})
                    .unwrap()
            };
            match then {
                Then::AppOpens => {
                    let asked = scope.spawn(ask);
                    std::thread::sleep(Duration::from_secs(1));
                    // The first agent begins nothing that would be waited for.
                    let refused = first
                        .rpc("tools/call", json!({"name":"list_projects","arguments":{}}))
                        .to_string();
                    assert!(refused.contains("changing hands"), "{refused}");
                    assert_eq!(asked.join().unwrap(), HandoffOutcome::HandedOff);
                }
                Then::Stopped => {
                    let asked = scope.spawn(ask);
                    std::thread::sleep(Duration::from_secs(1));
                    assert!(!asked.is_finished(), "nothing was in the way");
                    stop_headless_host(&profile, Duration::from_secs(10));
                    assert_eq!(asked.join().unwrap(), HandoffOutcome::HandedOff);
                    assert!(first.child.try_wait().unwrap().is_none(), "the helper was ended");
                }
                Then::FirstLeaves => {
                    first.input.take();
                    assert!(first.child.wait().unwrap().success());
                }
                Then::FirstIsEnded => {
                    let began = std::time::Instant::now();
                    unsafe { libc::kill(first.child.id() as i32, libc::SIGTERM) };
                    assert!(first.child.wait().unwrap().success(), "it ended mid-call");
                    assert!(began.elapsed() < Duration::from_secs(10));
                }
            }
            let ran = ran.join().unwrap().to_string();
            if halts {
                assert!(ran.contains("rolled back"), "{ran}");
            } else {
                assert!(ran.contains("whole"), "{then:?}: {ran}");
            }
        });
        // It goes on, here as the host itself.
        second.tool("open_project", json!({"projectId":project}));
        second.tool("start_session", json!({"prompt":"Go on"}));
        second.finish();
    };
    std::thread::scope(|scope| {
        for then in [Then::AppOpens, Then::Stopped, Then::FirstLeaves, Then::FirstIsEnded] {
            scope.spawn(move || case(then));
        }
    });
}
