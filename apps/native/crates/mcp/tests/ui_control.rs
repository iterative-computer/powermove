//! `pm.ui`: an agent reads, acts on, places and binds every surface of the
//! editor through one generic path, and acts in the person's own view only
//! through `pm.ui.present` (an in-app run, on their explicit ask, logged).
//! The window is synthetic: it answers the panel tools as the app's bridge
//! does and writes the keymap setting as Settings › Shortcuts does.
mod writer;

use pm_kernel::{
    KernelActor, KernelConfig, KernelHandle,
    session::{ShellCall, ShellReply},
    state::{StateOp, StateTransaction},
};
use pm_mcp::{Automation, McpSession, Result, automation::SurfaceHook};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// The app window as far as panels, commands and keys go.
struct Window {
    kernel: KernelHandle,
    docks: Mutex<Value>,
    /// The panel that has the whole window.
    owner: Mutex<Value>,
    calls: Mutex<Vec<(String, Value)>>,
}
const PANELS: &[(&str, &str)] = &[
    ("timeline", "Timeline"),
    ("inspector", "Properties"),
    ("viewer", "Viewer"),
    ("assets", "Project"),
    ("color", "Color"),
    ("scopes", "Scopes"),
    ("settings", "Settings"),
    ("pexels.browser", "Pexels"),
];
impl Window {
    fn tools(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls.iter().map(|(tool, args)| match args["command"].as_str() {
            Some(command) => format!("{tool} {command}"),
            None => tool.clone(),
        }).collect()
    }
    fn last(&self, tool: &str) -> Value {
        let calls = self.calls.lock().unwrap();
        calls.iter().rev().find(|(t, _)| t == tool).map(|(_, a)| a.clone()).unwrap_or(Value::Null)
    }
}
impl SurfaceHook for Window {
    fn call(&self, tool: &str, _: Option<&str>, args: &Value) -> Result<Value> {
        self.calls.lock().unwrap().push((tool.into(), args.clone()));
        let layout = || json!({"workspace":{"id":"w1","name":"Standard"},"docks":self.docks.lock().unwrap().clone(),"window":self.owner.lock().unwrap().clone(),
            "registeredPanels":PANELS.iter().map(|(id, title)| json!({"id":id,"title":title})).collect::<Vec<_>>()});
        Ok(match tool {
            "get_panel_layout" => layout(),
            "list_commands" => json!({"commands":[
                {"command":"split","args":[],"label":"Split Layer","menu":"Edit","keys":["⇧⌘D"],"enabled":true,"checked":false},
                {"command":"timeline.tool:split","args":[],"label":"Split Tool","menu":"Tools","keys":["C"],"enabled":true,"checked":false},
                {"command":"viewer.grid","args":[],"label":"Grid","menu":"View","keys":[],"enabled":true,"checked":false},
                {"command":"transport.play","args":"","label":"Play","menu":"Playback","keys":[],"enabled":true,"checked":false},
                {"command":"shortcuts","args":"[{op}]","label":"Set the Keyboard Shortcuts","menu":"Settings","keys":[],"enabled":true,"checked":false}]}),
            "get_panel_state" => json!({"panelId":args["panelId"],"text":"Exposure 0.0",
                "controls":[{"ref":"c1","label":"Exposure","kind":"slider","value":"0.0"},{"ref":"c2","label":"Reset","kind":"button"}]}),
            "interact_panel" => json!({"panelId":args["panelId"],"acted":args["ref"]}),
            "open_panel" => json!({"panelId":args["panelId"],"controls":[]}),
            "set_panel_layout" => {
                *self.docks.lock().unwrap() = args["docks"].clone();
                json!({"workspaceId":"w2","name":args["name"],"layout":layout()})
            }
            "panel_begin" => json!({"build_id":"panel-build-1","placement":args["placement"]}),
            "panel_build" => json!({"build_id":args["build_id"],"event":args["event"],"accepted":true}),
            "run_command" => {
                let command = args["command"].as_str().unwrap_or_default();
                if command == "shortcuts" {
                    // As Settings › Shortcuts stores a whole keymap.
                    let value = &args["args"][0]["value"];
                    self.kernel
                        .state_transaction(StateTransaction {
                            ops: vec![StateOp::Setting {
                                key: "keymap".into(),
                                value: Some(pm_model::json::parse(&value.to_string()).unwrap()),
                            }],
                            ..Default::default()
                        })
                        .wait()
                        .unwrap()
                        .unwrap();
                }
                json!({"command":command,"ran":true,"projectChanged":false})
            }
            _ => json!({}),
        })
    }
}

struct Extensions(PathBuf);
impl pm_mcp::extensions::ExtensionHost for Extensions {
    fn roots(&self) -> Vec<PathBuf> {
        vec![self.0.join("live")]
    }
    fn history(&self) -> PathBuf {
        self.0.join("history")
    }
    fn builtins(&self) -> Option<PathBuf> {
        None
    }
    fn manifest(&self, raw: &Value) -> std::result::Result<Value, String> {
        Ok(raw.clone())
    }
    fn check(&self, _: &pm_ext_history::origin::Origin, _: &Value) -> std::result::Result<(), String> {
        Ok(())
    }
    fn reload(&self, _: &[String]) {}
    fn health(&self) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }
    fn versions(&self) -> pm_ext_history::History {
        pm_ext_history::History::new(&self.0)
    }
    fn hold(&self) -> pm_mcp::Result<pm_ext_history::Lock> {
        writer::hold(&self.0)
    }
    fn replace(
        &self,
        held: &pm_ext_history::Lock,
        change: pm_mcp::extensions::Change<'_>,
    ) -> pm_mcp::Result<()> {
        writer::replace(&self.0, held, change)
    }
    fn api_pack(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

struct Fixture {
    root: PathBuf,
    host: Arc<Mutex<Automation>>,
    window: Arc<Window>,
    _actor: KernelActor,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.host.lock().unwrap().close_headless();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(pm_kernel::new_id("ui-control"));
    let library = root.join("library");
    std::fs::create_dir_all(&library).unwrap();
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
    automation
        .create_project(&json!({"name":"Synthetic UI control"}))
        .unwrap();
    let window = Arc::new(Window {
        kernel: actor.handle(),
        owner: Mutex::default(),
        docks: Mutex::new(json!([
            {"id":"left","size":280,"panels":[{"id":"assets","title":"Project","collapsed":false,"flex":true,"size":null}]},
            {"id":"center","size":null,"panels":[{"id":"viewer","title":"Viewer","collapsed":false,"flex":true,"size":null}]},
            {"id":"right","size":300,"panels":[{"id":"inspector","title":"Properties","collapsed":false,"flex":true,"size":null}]},
            {"id":"bottom","size":320,"panels":[{"id":"timeline","title":"Timeline","collapsed":false,"flex":true,"size":null}]}])),
        calls: Mutex::default(),
    });
    automation.surfaces = Some(window.clone());
    automation.extensions = Some(Arc::new(Extensions(root.join("extensions"))));
    // One issued token: the in-app run the person started.
    automation.agent_grants = Some(Arc::new(|token: &str| {
        (token == "in-app").then(|| ("run-1".to_owned(), "project".to_owned()))
    }));
    Fixture {
        root,
        host: Arc::new(Mutex::new(automation)),
        window,
        _actor: actor,
    }
}
fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}
fn session(f: &Fixture, in_app: bool) -> (McpSession, Value) {
    let mut s = McpSession::new(f.host.clone());
    if in_app {
        s.set_agent_run("in-app");
    }
    let started = ok(s.call(
        "start_session",
        json!({"prompt":"Synthetic UI control","includeExtensionStaging":true}),
    ));
    (s, started)
}
/// A script's returned value; panics with the script's output if it failed.
fn script(s: &mut McpSession, body: &str) -> Value {
    let out = s.call("run_script", json!({ "script": body }));
    let text = out["content"][0]["text"].as_str().unwrap_or_default().to_owned();
    let result: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    assert_eq!(out["isError"], false, "{text}");
    assert_ne!(result["ok"], false, "{text}");
    result["value"].clone()
}
/// A script's failure message.
fn script_error(s: &mut McpSession, body: &str) -> String {
    let out = s.call("run_script", json!({ "script": body }));
    let text = out["content"][0]["text"].as_str().unwrap_or_default().to_owned();
    assert!(out["isError"] == true || text.contains("\"ok\":false"), "expected a failure: {text}");
    text
}

#[test]
fn every_surface_reads_acts_places_and_forks_or_says_why_not() {
    let f = fixture();
    let (mut s, _) = session(&f, true);
    let surfaces = script(&mut s, "return await pm.ui.surfaces();");
    let list = surfaces.as_array().unwrap();
    for (id, _) in PANELS {
        let surface = list.iter().find(|x| x["id"] == *id).unwrap_or_else(|| panic!("{id}"));
        // Settings is listed once, as data.
        assert_eq!(surface["kind"], if *id == "settings" { "settings" } else { "panel" });
        assert_eq!(surface["can"]["read"], true, "{surface}");
        assert_eq!(list.iter().filter(|x| x["id"] == *id).count(), 1, "{id}");
    }
    for id in ["layout", "keymap", "commands", "menus", "toolbar", "statusBar", "themes", "settings", "extensions"] {
        assert!(list.iter().any(|x| x["id"] == id), "{id}");
    }
    // Every capability is there, or a note says why and what to do instead.
    for surface in list {
        let can = surface["can"].as_object().unwrap();
        let missing = can.values().any(|v| v == false);
        assert!(!missing || !surface["notes"].as_array().unwrap().is_empty(), "{surface}");
        assert!(surface["extend"].as_str().is_some_and(|e| !e.is_empty()), "{surface}");
    }
    let timeline = list.iter().find(|x| x["id"] == "timeline").unwrap();
    assert_eq!(timeline["fork"], "timeline");
    assert_eq!(timeline["state"], "shown");
    assert_eq!(timeline["dock"], json!({"id":"bottom","index":0}));
    assert!(timeline["extend"].as_str().unwrap().contains("timeline.chrome"));
    assert!(timeline["commands"].as_array().unwrap().contains(&json!("timeline.tool:split")));
    let color = list.iter().find(|x| x["id"] == "color").unwrap();
    assert_eq!((color["state"].as_str(), color["fork"].as_str()), (Some("closed"), Some("color")));
    let settings = list.iter().find(|x| x["id"] == "settings").unwrap();
    assert_eq!((settings["can"]["fork"].as_bool(), settings["can"]["place"].as_bool()), (Some(false), Some(false)));
    let toolbar = list.iter().find(|x| x["id"] == "toolbar").unwrap();
    assert!(toolbar["extend"].as_str().unwrap().contains("toolbar.contribute"));

    // An interface with the whole window is what is on screen, docked or not.
    *f.window.owner.lock().unwrap() = json!("pexels.browser");
    let state = script(&mut s, "return Object.fromEntries((await pm.ui.surfaces()).filter((x) => x.kind === 'panel').map((x) => [x.id, x.state]));");
    assert_eq!((&state["pexels.browser"], &state["timeline"], &state["color"]), (&json!("shown"), &json!("collapsed"), &json!("closed")));
    *f.window.owner.lock().unwrap() = Value::Null;

    // Reads: a panel's controls, the layout as one object, commands, settings.
    let read = script(
        &mut s,
        "return { panel: await pm.ui.read('color'), workspace: await pm.ui.read('workspace'), \
         commands: (await pm.ui.read('commands')).commands as Json, settings: await pm.ui.read('settings') };",
    );
    assert_eq!(read["panel"]["controls"][0]["label"], "Exposure");
    assert_eq!(read["workspace"]["docks"][3]["panels"][0]["id"], "timeline");
    assert!(read["commands"].as_array().unwrap().iter().any(|c| c["id"] == "split"));
    assert!(read["settings"]["settings"].is_object());
    // Act on a panel control by its label.
    script(&mut s, "return await pm.ui.act('color', 'click', { control: 'reset' });");
    assert_eq!(f.window.last("interact_panel"), json!({"panelId":"color","ref":"c2","action":"click"}));
    s.finish(true).unwrap();
}

#[test]
fn place_docks_closes_and_writes_the_whole_layout() {
    let f = fixture();
    let (mut s, _) = session(&f, true);
    script(&mut s, "return await pm.ui.place('color', { dock: 'right', index: 0, size: 360 });");
    let written = f.window.last("set_panel_layout");
    let right = written["docks"].as_array().unwrap().iter().find(|d| d["id"] == "right").unwrap().clone();
    assert_eq!(right["panels"], json!([{"id":"color","size":360},{"id":"inspector","flex":true}]));
    assert_eq!(written["name"], "Standard (agent)");
    script(&mut s, "return await pm.ui.place('inspector', 'close');");
    let written = f.window.last("set_panel_layout");
    assert!(!written.to_string().contains("\"inspector\""), "{written}");
    script(&mut s, "return await pm.ui.place('scopes', 'open');");
    assert_eq!(f.window.last("open_panel"), json!({"panelId":"scopes"}));
    // The whole layout as one object, read, changed and written back.
    script(
        &mut s,
        "const layout = await pm.ui.read('layout') as unknown as WorkspaceLayout;\n\
         layout.name = 'Edit';\n\
         layout.docks = layout.docks.filter((d) => d.id !== 'right');\n\
         return await pm.ui.place('workspace', layout);",
    );
    let written = f.window.last("set_panel_layout");
    assert_eq!(written["name"], "Edit");
    assert!(written["docks"].as_array().unwrap().iter().all(|d| d["id"] != "right"));
    s.finish(true).unwrap();
}

#[test]
fn an_in_app_agent_binds_keys_and_keeps_the_persons_other_keys() {
    let f = fixture();
    // The person's own keys before the run.
    f.window
        .kernel
        .state_transaction(StateTransaction {
            ops: vec![StateOp::Setting {
                key: "keymap".into(),
                value: Some(
                    pm_model::json::parse(
                        &json!({"preset":"premiere-pro","bindings":[
                            {"command":"split","args":[],"keys":["shift+b","cmd+k"]},
                            {"command":"gotoStart","args":[],"keys":["home"]}]})
                        .to_string(),
                    )
                    .unwrap(),
                ),
            }],
            ..Default::default()
        })
        .wait()
        .unwrap()
        .unwrap();
    let (mut s, _) = session(&f, true);
    let bound = script(&mut s, "return await pm.ui.bind('shift+b', 'timeline.tool:split');");
    assert_eq!(bound["keys"], json!(["shift+b"]));
    assert_eq!(bound["preset"], "premiere-pro");
    let written = &f.window.last("run_command")["args"][0]["value"];
    assert_eq!(
        written,
        &json!({"preset":"premiere-pro","bindings":[
            {"command":"split","args":[],"keys":["cmd+k"]},
            {"command":"gotoStart","args":[],"keys":["home"]},
            {"command":"timeline.tool:split","args":[],"keys":["shift+b"]}]}),
        "the key moves from split to the Split tool; every other key stays"
    );
    let keymap = script(&mut s, "return await pm.ui.read('keymap');");
    assert_eq!(keymap["preset"], "premiere-pro");
    assert_eq!(keymap["own"].as_array().unwrap().len(), 3);
    assert!(keymap.get("presets").is_none());
    for change in [
        "await pm.commands.run('shortcuts' as never, [{op:'preset',value:'final-cut-pro'}]);",
        "await pm.commands.run('shortcuts' as never, [{op:'set',value:{preset:'after-effects',bindings:[]}}]);",
    ] {
        let error = script_error(&mut s, change);
        assert!(error.contains("pm.ui.bind"), "{error}");
    }
    assert_eq!(script(&mut s, "return await pm.ui.read('keymap');"), keymap);
    // The same through act.
    script(&mut s, "return await pm.ui.act('keymap', 'bind', { keys: ['alt+b'], command: 'split' });");
    s.finish(true).unwrap();
}

#[test]
fn the_persons_view_stays_theirs_unless_they_ask_and_present_is_logged() {
    let f = fixture();
    let (mut s, _) = session(&f, true);
    // Without an ask, view and transport commands stay private.
    let private = script(&mut s, "return await pm.ui.act('viewer', 'transport.play');");
    assert_eq!(private["ran"], false, "{private}");
    assert!(!f.window.tools().iter().any(|t| t.contains("transport.")));
    let error = script_error(&mut s, "return await pm.ui.present('transport.play', { ask: '' });");
    assert!(error.contains("quote their request"), "{error}");
    let error = script_error(&mut s, "return await pm.ui.present('split', { ask: 'split it' });");
    assert!(error.contains("view and transport commands"), "{error}");
    assert!(!f.window.tools().iter().any(|t| t.contains("transport.") || t == "run_command split"));

    // On the person's ask: from the top, then play, in their own view.
    let shown = script(
        &mut s,
        "const ask = 'play the reel from the top';\n\
         await pm.ui.present('transport.seek', { ask, args: [0] });\n\
         const played = await pm.ui.present('transport.play', { ask });\n\
         return { played, log: await pm.ui.presented() };",
    );
    assert_eq!(shown["played"]["presented"]["command"], "transport.play");
    assert_eq!(shown["log"].as_array().unwrap().len(), 2);
    assert_eq!(shown["log"][0]["args"], json!([0]));
    assert_eq!(shown["log"][1]["ask"], "play the reel from the top");
    assert_eq!(shown["log"][1]["run"], "run-1");
    let reached: Vec<String> = f.window.tools().into_iter().filter(|t| t.contains("transport.")).collect();
    assert_eq!(reached, ["run_command transport.seek", "run_command transport.play"]);
    // The run's log comes back when it finishes.
    let finished = ok(s.call("finish_session", json!({"commit":true})));
    assert_eq!(finished["presented"].as_array().unwrap().len(), 2, "{finished}");
}

#[test]
fn present_is_refused_outside_an_in_app_run() {
    let f = fixture();
    let (mut s, _) = session(&f, false);
    let error = script_error(&mut s, "return await pm.ui.present('transport.play', { ask: 'play it' });");
    assert!(error.contains("only for an in-app run"), "{error}");
    assert!(!f.window.tools().iter().any(|t| t.contains("transport.")));
    s.finish(true).unwrap();
}

/// The owner's six requests, as a scripted agent makes them through `pm`
/// (and its own file tool for extension source in the staging folder).
#[test]
fn the_six_requests_succeed_through_pm() {
    let f = fixture();
    let (mut s, started) = session(&f, true);
    let staging = PathBuf::from(started["stagingDirectory"].as_str().unwrap());
    let write = |id: &str, entry: &str| {
        let dir = staging.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            json!({"id":id,"name":id,"version":"1.0.0","apiVersion":4,"entry":"index.tsx","author":"agent"}).to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("index.tsx"), entry).unwrap();
    };
    let publish = |s: &mut McpSession, id: &str, summary: &str| {
        script(
            s,
            &format!(
                "return await pm.extensions.publish({{ extensions: [{{ id: {id:?}, action: 'created', summary: {summary:?} }}] }});"
            ),
        )
    };

    // 1. "set up my workspace for colour grading"
    script(
        &mut s,
        "const panels = (await pm.ui.surfaces()).filter((x) => x.kind === 'panel').map((x) => x.id);\n\
         const has = (id: string) => panels.includes(id);\n\
         return await pm.ui.place('layout', { name: 'Colour', docks: [\n\
           { id: 'left', size: 300, panels: [{ id: 'scopes' }] },\n\
           { id: 'center', panels: [{ id: 'viewer' }] },\n\
           { id: 'right', size: 360, panels: [{ id: has('color') ? 'color' : 'inspector' }, { id: 'inspector', size: 260 }] },\n\
           { id: 'bottom', size: 220, panels: [{ id: 'timeline' }] },\n\
         ] });",
    );
    let colour = f.window.last("set_panel_layout");
    assert_eq!(colour["name"], "Colour");
    assert!(colour.to_string().contains("\"color\"") && colour.to_string().contains("\"scopes\""));

    // 2. "add a toolbar button that splits at the playhead"
    write(
        "split-button",
        "import type { ActivateContext } from \"powermove/builtin\";\n\
         export function activate(ctx: ActivateContext) {\n\
           ctx.toolbar.contribute({ id: \"split-button.split\", label: \"Split\", icon: \"scissors\", tooltip: \"Split at the playhead\",\n\
             onClick: () => ctx.workspace.runCommand(\"split\") });\n\
         }\n",
    );
    let published = publish(&mut s, "split-button", "Toolbar button that splits the selected clips at the playhead");
    assert!(published.to_string().contains("split-button"), "{published}");

    // 3. "make a panel that lists every cut with its reason"
    script(
        &mut s,
        "const cuts = await pm.cuts.list();\n\
         return await pm.panels.begin({ title: 'Cuts', placement: { tab_in: 'inspector' }, planned: [{ kind: 'list', label: `${cuts.length} cuts with reasons` }] });",
    );
    // The panel reads the cut records on each clip (`cuts` on a layer: kind,
    // reason) from the live project. The synthetic host's check accepts any
    // source: this proves the pm path, not the panel's compile.
    write(
        "cut-list",
        "import { useEffect, useState } from \"powermove/hooks\";\n\
         import type { ActivateContext } from \"powermove/builtin\";\n\
         let host: ActivateContext[\"host\"];\n\
         export function activate(ctx: ActivateContext) { host = ctx.host; }\n\
         type Cut = { kind: string; reason: string };\n\
         function cutsOf(doc: any): Cut[] {\n\
           const out: Cut[] = [];\n\
           const walk = (v: any) => { if (!v || typeof v !== \"object\") return; if (Array.isArray(v.cuts)) for (const c of v.cuts) out.push({ kind: c.kind ?? \"other\", reason: c.reason ?? \"\" }); for (const x of Object.values(v)) walk(x); };\n\
           walk(doc); return out;\n\
         }\n\
         export function view() {\n\
           const [cuts, setCuts] = useState<Cut[]>([]);\n\
           useEffect(() => { host.query(\"project\").then((doc) => setCuts(cutsOf(doc))); }, []);\n\
           return <scroll>{cuts.map((c, i) => <text key={i}>{`${c.kind}: ${c.reason}`}</text>)}</scroll>;\n\
         }\n",
    );
    publish(&mut s, "cut-list", "Panel listing every cut with its reason");
    script(&mut s, "return await pm.panels.build({ build_id: 'panel-build-1', event: 'ready', panelId: 'cut-list' });");
    assert_eq!(f.window.last("panel_build")["event"], "ready");

    // 4. "make the timeline clips taller and change their colour"
    write(
        "tall-clips",
        "import type { ActivateContext } from \"powermove/builtin\";\n\
         export function activate(ctx: ActivateContext) { ctx.timeline.chrome({ rowHeight: 44, clipRadius: 4 }); }\n",
    );
    publish(&mut s, "tall-clips", "Taller timeline rows");
    script(
        &mut s,
        "const clip = await pm.layers.add('solid', { name: 'Clip', duration: 2 });\n\
         const clips = (await pm.layers.list()).map((l) => l.id);\n\
         await pm.layers.set(clips.length ? clips : [clip], { color: '#3FA7D6' });\n\
         return clips;",
    );
    let project = f.host.lock().unwrap().active_project().unwrap();
    let document = f.host.lock().unwrap().read_document(&project).unwrap();
    assert!(document.to_string().to_lowercase().contains("3fa7d6"), "the clips' colour is in the project");

    // 5. "map Shift+B to blade"
    let bound = script(
        &mut s,
        "const blade = (await pm.ui.read('commands')).commands as { id: string; title: string }[];\n\
         const id = blade.find((c) => /split tool|blade/i.test(c.title))?.id ?? 'timeline.tool:split';\n\
         return await pm.ui.bind('shift+b', id);",
    );
    assert_eq!(bound["command"], "timeline.tool:split");
    assert_eq!(bound["keys"], json!(["shift+b"]));

    // 6. "play the reel from the top" (an explicit ask)
    script(
        &mut s,
        "const ask = 'play the reel from the top';\n\
         await pm.ui.present('transport.seek', { ask, args: [0] });\n\
         return await pm.ui.present('transport.play', { ask });",
    );
    let tools = f.window.tools();
    assert!(tools.ends_with(&["run_command transport.seek".to_owned(), "run_command transport.play".to_owned()]), "{tools:?}");
    let finished = ok(s.call("finish_session", json!({"commit":true})));
    assert_eq!(finished["presented"].as_array().unwrap().len(), 2);
    // The published extensions are live in the user folder.
    for id in ["split-button", "cut-list", "tall-clips"] {
        assert!(f.root.join("extensions/live").join(id).join("index.tsx").is_file(), "{id}");
    }
}
