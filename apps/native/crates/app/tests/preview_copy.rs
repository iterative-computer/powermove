//! Powermove Preview end to end, through the real app executable: the
//! shipping app makes a library (a project file in the person's folder with
//! media from another folder, and a library project); Preview copies it,
//! opens the cloned project, edits, saves, leaves unsaved work, makes an
//! extension, crashes, recovers, and copies again. The main app's profile,
//! its project file and the media folder stay byte for byte and time for
//! time, and the guard refuses writes there in a Preview process.
#![cfg(target_os = "macos")] // Preview needs a Mac (`preview::start`).
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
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
    fn new(profile: &Path, project: Option<&Path>, env: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_powermove-native"));
        command.args(["--powermove-mcp", "--profile"]).arg(profile);
        command
            .env_remove("PM_NATIVE_PREVIEW")
            .env_remove("PM_PREVIEW_MAIN_PROFILE");
        command.envs(env.iter().copied());
        if let Some(project) = project {
            command.arg(project);
        }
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
        let mut client = Self {
            child,
            input: Some(input),
            output: rx,
            next: 0,
        };
        client.rpc("initialize", json!({}));
        client
    }
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let input = self.input.as_mut().unwrap();
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params})
        )
        .unwrap();
        input.flush().unwrap();
        let line = self
            .output
            .recv_timeout(Duration::from_secs(60))
            .expect("MCP response timed out");
        let result: Value = serde_json::from_str(&line).expect("stdout must contain JSON-RPC only");
        assert_eq!(result["id"], self.next);
        assert!(result.get("error").is_none(), "{result}");
        result["result"].clone()
    }
    fn tool(&mut self, name: &str, args: Value) -> Value {
        let r = self.try_tool(name, args);
        r.unwrap_or_else(|e| panic!("{name}: {e}"))
    }
    fn try_tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let r = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        let text = r["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if r["isError"] != false {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn finish(mut self) {
        self.input.take();
        assert!(self.child.wait().unwrap().success());
    }
    fn crash(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

/// Every file and folder under `root`: bytes, modification and change time.
type Tree = BTreeMap<PathBuf, (Option<Vec<u8>>, i64, i64, i64)>;
fn snapshot(root: &Path) -> Tree {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let m = std::fs::symlink_metadata(&dir).unwrap();
        out.insert(dir.clone(), (None, m.mtime(), m.mtime_nsec(), m.ctime()));
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let m = std::fs::symlink_metadata(&path).unwrap();
            if m.is_dir() {
                stack.push(path);
            } else {
                let bytes = std::fs::read(&path).ok();
                out.insert(path, (bytes, m.mtime(), m.mtime_nsec(), m.ctime()));
            }
        }
    }
    out
}
fn layers(client: &mut Client) -> u64 {
    client.tool("get_project_state", json!({"indexOnly":true}))["layerCount"]
        .as_u64()
        .unwrap()
}
/// A Preview process's verdict on writing `path`: 0 written, 77 refused.
fn probe(home: &Path, main: &Path, preview: &Path, path: &Path) -> i32 {
    Command::new(env!("CARGO_BIN_EXE_powermove-native"))
        .args(["--powermove-mcp", "--profile"])
        .arg(preview)
        .env("HOME", home)
        .env("PM_NATIVE_PREVIEW", "1")
        .env("PM_PREVIEW_MAIN_PROFILE", main)
        .env("PM_PREVIEW_WRITE_PROBE", path)
        .stdin(Stdio::null())
        .status()
        .unwrap()
        .code()
        .unwrap_or(-1)
}

#[test]
fn preview_copies_from_the_main_app_and_never_writes_to_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let main = root.join("main-profile");
    let preview = root.join("preview-profile");
    let owner = root.join("Owner");
    let footage = root.join("Footage");
    for dir in [&home, &owner, &footage] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let clip = footage.join("clip.mov");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures/h264-aac.mov"),
        &clip,
    )
    .unwrap();
    let cut = owner.join("Cut.pmv");
    let project = json!({"id":"P","name":"Synthetic cut","compId":"C","compName":"Main","w":64,"h":36,"fps":30,"dur":2,"layers":[],"assets":{},"comps":{}});
    std::fs::write(&cut, serde_json::to_vec(&project).unwrap()).unwrap();

    // The shipping app makes the main library: the project file (media from
    // another folder) and a library project.
    let shipping = [("HOME", home.as_path())];
    let mut app = Client::new(&main, Some(&cut), &shipping);
    let cut_id = app.tool("list_projects", json!({}))["currentProjectId"]
        .as_str()
        .unwrap()
        .to_owned();
    app.tool("start_session", json!({"prompt":"Synthetic main cut"}));
    let asset = app.tool("import_media_to_timeline", json!({"path":clip}))["assetId"].clone();
    app.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"main","layerType":"solid","name":"Main"}]}),
    );
    app.tool("save_project", json!({}));
    app.tool("finish_session", json!({"commit":true}));
    let library_id = app.tool("create_project", json!({"name":"Synthetic library"}))["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    app.tool(
        "start_session",
        json!({"prompt":"Synthetic library project"}),
    );
    app.tool(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"lib","layerType":"solid","name":"Library"}]}),
    );
    app.tool("save_project", json!({}));
    app.tool("finish_session", json!({"commit":true}));
    app.finish();
    let main_layers = 2;
    let before = [&main, &owner, &footage].map(|p| snapshot(p));

    // Preview's first launch copies; the project opens from its clone.
    let env = [
        ("HOME", home.as_path()),
        ("PM_NATIVE_PREVIEW", Path::new("1")),
        ("PM_PREVIEW_MAIN_PROFILE", main.as_path()),
    ];
    let clone = preview.join("Projects/Cut.pmv");
    let mut first = Client::new(&preview, None, &env);
    assert_eq!(std::fs::read(&clone).unwrap(), std::fs::read(&cut).unwrap());
    let listed = first.tool("list_projects", json!({})).to_string();
    assert!(
        listed.contains(&cut_id) && listed.contains(&library_id),
        "{listed}"
    );
    assert!(!listed.contains(owner.to_str().unwrap()), "{listed}");
    first.tool("open_project", json!({"projectId":cut_id}));
    first.tool("start_session", json!({"prompt":"Synthetic preview edit"}));
    assert_eq!(layers(&mut first), main_layers);
    first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"saved","layerType":"solid","name":"Saved in Preview"}]}));
    first.tool("save_project", json!({}));
    first.tool("finish_session", json!({"commit":true}));
    assert_ne!(std::fs::read(&clone).unwrap(), std::fs::read(&cut).unwrap());
    // The library project too, then work left unsaved (only its journal).
    first.tool("open_project", json!({"projectId":library_id}));
    first.tool("start_session", json!({"prompt":"Synthetic library edit"}));
    first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"lib2","layerType":"solid","name":"Library edit"}]}));
    first.tool("save_project", json!({}));
    first.tool("finish_session", json!({"commit":true}));
    first.tool("open_project", json!({"projectId":cut_id}));
    first.tool("start_session", json!({"prompt":"Synthetic unsaved work"}));
    first.tool("apply_commands", json!({"commands":[{"type":"add_layer","id":"unsaved","layerType":"solid","name":"Unsaved"}]}));
    // The media is read (probe, waveform) where it is; nothing is written there.
    first.tool("probe_media", json!({"assetId":asset}));
    let waveform = first.try_tool("media_waveform", json!({"assetId":asset}));
    eprintln!(
        "media_waveform: {}",
        waveform
            .as_ref()
            .map_or_else(|e| e.clone(), |_| "made".into())
    );
    // An extension of Preview's own, with its history.
    let forked = first.try_tool("fork_builtin_extension", json!({"id":"timeline"}));
    eprintln!(
        "fork_builtin_extension: {}",
        forked
            .as_ref()
            .map_or_else(|e| e.clone(), |f| f.to_string())
    );
    if let Ok(forked) = forked {
        let panel = PathBuf::from(forked["dir"].as_str().unwrap()).join("panel.tsx");
        let source = std::fs::read_to_string(&panel).unwrap();
        std::fs::write(&panel, format!("{source}\n// Synthetic Preview edit\n")).unwrap();
        let published = first.try_tool(
            "publish_extensions",
            json!({"extensions":[{"id":"timeline-fork","action":"created","summary":"Synthetic"}]}),
        );
        eprintln!("publish_extensions: {published:?}");
    }
    first.tool("finish_session", json!({"commit":true}));
    first.crash();
    let walk = snapshot(&preview);
    let published: Vec<_> = walk
        .keys()
        .filter(|p| p.ends_with("timeline-fork") && !p.to_string_lossy().contains("mcp-runs"))
        .collect();
    assert!(
        published.contains(&&preview.join("extensions/timeline-fork")),
        "{published:?}"
    );

    // Crash recovery, in Preview's own profile.
    let mut second = Client::new(&preview, None, &env);
    let required = second.tool("open_project", json!({"projectId":cut_id}));
    assert_eq!(required["recoveryRequired"], true, "{required}");
    second.tool(
        "open_project",
        json!({"projectId":cut_id,"recovery":{"ticket":required["ticket"],"decision":"recover"}}),
    );
    second.tool("start_session", json!({"prompt":"Synthetic recovered"}));
    assert_eq!(layers(&mut second), main_layers + 2);
    second.tool("save_project", json!({}));
    second.tool("finish_session", json!({"commit":true}));
    second.finish();

    // Copy Library from Powermove…: the next launch replaces Preview's work.
    pm_first_launch::preview::request(&preview).unwrap();
    let mut third = Client::new(&preview, None, &env);
    assert!(!pm_first_launch::preview::requested(&preview));
    assert_eq!(std::fs::read(&clone).unwrap(), std::fs::read(&cut).unwrap());
    third.tool("open_project", json!({"projectId":cut_id}));
    third.tool("start_session", json!({"prompt":"Synthetic after copy"}));
    assert_eq!(layers(&mut third), main_layers);
    third.tool("finish_session", json!({"commit":true}));
    third.finish();

    // A Preview process may not write the main app's paths; its own, yes.
    for path in [
        main.join("store/synthetic.json"),
        main.join("synthetic.json"),
        cut.clone(),
        owner.join(".Cut.pmv.0b7c2c2e-2f0e-4c39-9d5b-1d8d4c3b2a10.tmp"),
    ] {
        assert_eq!(probe(&home, &main, &preview, &path), 77, "{path:?}");
    }
    assert_eq!(probe(&home, &main, &preview, &preview.join("probe")), 0);

    // The main app, its project file and the media folder: unchanged.
    assert_eq!([&main, &owner, &footage].map(|p| snapshot(p)), before);
}
