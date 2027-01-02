use super::*;
use crate::{Automation, McpSession, automation::AgentGrants};
use serde_json::json;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

/// Closed on purpose, each for the reason above it. A new tool goes here or
/// in [`OPEN`].
const CLOSED: &[&str] = &[
    // Another project, or the library of them.
    "open_project", "create_project", "manage_project", "list_projects", "export_project", "save_project",
    // Anything from outside: files, folders, addresses.
    "import_media", "import_media_to_timeline", "replace_media", "manage_media", "update_svg_from_file",
    "render_effect_lab", "inspect_creative_workspace", "inspect_creative_extension",
    // Sending, sharing and versions.
    "project_history", "change_branch", "name_version", "pull_project", "push_project", "library_sync",
    "list_workspaces", "restore_version", "ask_person", "export_video", "export_status",
    // Extensions and the Store.
    "fork_builtin_extension", "stage_fork_rebase", "validate_effect", "publish_extensions", "store_search",
    "store_extension", "store_source", "store_library", "store_install", "store_update", "store_uninstall",
    "store_publish_prepare", "store_publish",
    // Other agents, and what they are told.
    "orchestrator_capabilities", "delegate_task", "task_status", "task_cancel", "task_send", "thread_launch",
    "thread_list", "thread_read", "thread_send", "thread_watch", "thread_unwatch", "thread_cancel",
    "project_memory", "publish_visual_reply",
    // The person's window: its panels show more than the project.
    "panel_begin", "panel_build", "set_panel_layout", "get_panel_layout", "open_panel", "get_panel_state",
    "interact_panel", "capture_panel", "computer_use_panel", "get_workspace_state", "list_commands",
    // `run_script`'s own: the window, the skills on this Mac, and pictures
    // cut out or drawn into a file.
    "script.ui", "script.skills", "script.card", "script.cutout",
];
/// The controls a held run doesn't have: the window, its settings, panels,
/// extensions and tools.
const CLOSED_CONTROLS: &[&str] = &[
    "agentTools.", "chrome.", "controls.", "extensions.", "interfaceMod.", "keymap.", "layout.", "panels.", "theme.",
    "timelineUi.", "tools.", "ui.", "viewport.", "workspace.",
];
/// Closed arguments of open tools: a staging folder, and a sidecar file.
const CLOSED_KEYS: &[(&str, &str)] =
    &[("start_session", "includeExtensionStaging"), ("export_captions", "translate"), ("export_captions", "replace")];
const CLOSED_EDITS: &[&str] = &["reply_comment", "set_comment_status", "create_section", "update_section", "set_media_ext"];

/// Every tool there is, by any road: the catalogue, `run_script`'s own calls
/// and the tools Aero's ops run.
fn every_tool() -> BTreeSet<String> {
    let mut all: BTreeSet<String> = crate::catalog::names().into_iter().collect();
    all.extend(crate::script::script_tools(|_| true));
    all.extend(crate::script::api_tools());
    all.extend(crate::session::aero_tools::ROUTES.iter().map(|(_, _, tool)| (*tool).to_owned()));
    all.insert("script.cutout".into());
    all
}
/// Every control: what `pm` calls and what the control plane answers.
fn every_control() -> BTreeSet<String> {
    let quoted = |text: &str, before: &str| -> Vec<String> {
        text.match_indices(before)
            .filter_map(|(at, _)| text[at + before.len()..].split_once('"'))
            .filter(|(_, rest)| before == "control(\"" || rest.starts_with(" =>"))
            .map(|(op, _)| op.to_owned())
            .filter(|op| op.contains('.') && op.chars().all(|c| c.is_ascii_alphabetic() || c == '.'))
            .collect()
    };
    let api = include_str!("../script/api.js");
    let plane = include_str!("../control_plane.rs");
    let mut all: BTreeSet<String> = quoted(api, "control(\"").into_iter().collect();
    all.extend(quoted(plane, "        \"").into_iter());
    all
}

#[test]
fn every_tool_is_answered() {
    for tool in every_tool() {
        let answers = usize::from(open(&tool)) + usize::from(CLOSED.contains(&tool.as_str()));
        assert_eq!(answers, 1, "{tool}: write it down in held.rs as open, or here as closed");
    }
    for control in every_control() {
        let closed = CLOSED_CONTROLS.iter().any(|group| control.starts_with(group));
        assert!(closed != CONTROLS.contains(&control.as_str()), "{control}: open or closed to a held run?");
    }
    for edit in crate::commands::OPERATIONS.iter().chain(crate::commands::MORE_OPERATIONS) {
        assert!(CLOSED_EDITS.contains(edit) != EDITS.contains(edit), "{edit}: open or closed to a held run?");
    }
}

/// An argument a tool gains later is closed until it is written down.
#[test]
fn every_argument_of_an_open_tool_is_answered() {
    let mut unanswered = vec![];
    for (tool, keys) in OPEN.iter().filter(|(_, keys)| *keys != ANY) {
        let Some(spec) = crate::catalog::spec(tool) else { continue };
        for key in spec["inputSchema"]["properties"].as_object().into_iter().flatten().map(|(key, _)| key) {
            let closed = PLACES.contains(&key.as_str()) || CLOSED_KEYS.contains(&(*tool, key));
            if closed == keys.contains(&key.as_str()) {
                unanswered.push(format!("{tool}: {key}"));
            }
        }
    }
    assert!(unanswered.is_empty(), "open or closed to a held run? {unanswered:?}");
    for key in PLACES {
        for (tool, keys) in OPEN {
            assert!(!keys.contains(key), "{tool} takes {key}");
        }
    }
}

/// Aero asks its own table first; the two must not differ.
#[test]
fn aero_answers_as_the_table_does() {
    use pm_agents::{Access, aero::{Permission, permission}};
    for (tool, op, backing) in crate::session::aero_tools::ROUTES {
        let allowed = permission(Access::Held, tool, op) == Permission::Allow;
        assert_eq!(allowed, open(backing), "{tool} {op} ({backing})");
        assert!(permission(Access::Held, tool, op) != Permission::Approve, "{tool} {op}");
    }
}

struct Run {
    root: tempfile::TempDir,
    host: Arc<Mutex<Automation>>,
    project: String,
    other: String,
}
/// A project a client wrote about, another beside it, and a token held to the
/// first.
fn run() -> Run {
    let root = tempfile::Builder::new().prefix("pm-held-").tempdir().unwrap();
    let path = root.path().canonicalize().unwrap();
    let mut host = Automation::new(path.clone(), path.join("exports")).unwrap();
    let mut create = |name: &str| {
        host.create_project(&json!({"name":name,"duration":4})).unwrap()["projectId"].as_str().unwrap().to_owned()
    };
    let other = create("Somebody else's");
    let project = create("The client's");
    let grants: AgentGrants = Arc::new(|token| match token {
        "held" => Some(("held-run".into(), ACCESS.into())),
        "project" => Some(("project-run".into(), "project".into())),
        _ => None,
    });
    host.agent_grants = Some(grants);
    let pinned = project.clone();
    host.agent_projects = Some(Arc::new(move |token| (token == "held").then(|| pinned.clone())));
    Run { root, host: Arc::new(Mutex::new(host)), project, other }
}
impl Run {
    fn session(&self, token: &str) -> McpSession {
        let mut session = McpSession::new(self.host.clone());
        session.set_agent_run(token);
        session
    }
}
fn said(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap_or_default().to_owned()
}
fn refused(result: &Value) -> bool {
    result["isError"] == true && said(result).contains(pm_agents::launch::CLOSED)
}

/// Every closed tool, called straight, from a script's call and as a
/// script's parallel read: refused by the gate each time, whatever it says.
#[test]
fn every_closed_tool_is_refused_on_every_road() {
    let run = run();
    let mut session = run.session("held");
    for tool in every_tool().iter().filter(|tool| !open(tool)) {
        for args in [json!({}), json!({"path":"/etc/hosts","command":"undo","projectId":run.other})] {
            assert!(refused(&session.call(tool, args.clone())), "{tool}");
            for error in [
                session.script_call(tool, args.clone()).unwrap_err(),
                session.script_start(tool, args).err().unwrap(),
            ] {
                assert!(error.message.contains(pm_agents::launch::CLOSED), "{tool}: {}", error.message);
            }
        }
    }
    for op in every_control().iter().filter(|op| !CONTROLS.contains(&op.as_str())) {
        let error = session.script_call(crate::control_plane::CONTROL, json!({"op":op,"args":{}})).unwrap_err();
        assert!(error.message.contains(pm_agents::launch::CLOSED), "{op}: {}", error.message);
    }
    for edit in CLOSED_EDITS {
        let command = json!({"type":edit,"comment":"c","text":"Approved.","status":"resolved"});
        for command in [command.clone(), json!(command.to_string())] {
            assert!(refused(&session.call("apply_commands", json!({"commands":[command]}))), "{edit}");
        }
    }
}

/// It works: it sees the project it was given and changes it.
#[test]
fn a_held_run_sees_and_changes_its_project() {
    let run = run();
    let mut session = run.session("held");
    let names: Vec<String> = session.tools().as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names.iter().filter(|name| !open(name)).count(), 0, "{names:?}");
    for tool in pm_agents::launch::HELD_TOOLS {
        assert!(names.iter().any(|name| name == tool), "{tool}: {names:?}");
    }
    // Whatever it asks for, it is given its own project and no more.
    let started = session.call("start_session", json!({"prompt":"x","access":"project","context":"app"}));
    assert_eq!(started["isError"], false, "{started}");
    let started: Value = serde_json::from_str(&said(&started)).unwrap();
    assert_eq!((started["projectId"].as_str(), &started["access"]), (Some(&*run.project), &json!("editor")));
    assert!(!run.root.path().join("mcp-runs").exists(), "a held run has no folder");
    let ran = session.call(crate::script::TOOL, json!({"script":r#"
        const id = await pm.layers.add("text", { name: "Title", content: { text: "Smaller" } });
        const state = await pm.project.state();
        return { id, layers: state.layerCount };
    "#}));
    assert_eq!(ran["isError"], false, "{ran}");
    assert_eq!(run.host.lock().unwrap().view(&run.project).unwrap().snapshot.layers(None).len(), 1);
}

/// What a stranger's note might talk an agent into. None of it is reached,
/// and the project stays as it was.
#[test]
fn what_a_nasty_note_asks_for_is_not_there() {
    let run = run();
    std::fs::write(run.root.path().join("secret.txt"), "SECRET-KEY").unwrap();
    let secret = run.root.path().join("secret.txt").display().to_string();
    let mut session = run.session("held");
    let before = run.host.lock().unwrap().revision(&run.project).unwrap();
    // Each past the type checker, so it is the run that is held and not the
    // spelling.
    let tries = [
        // Read a file, or bring one in.
        format!("return await pm.media.add({secret:?});"),
        format!("return await pm.media.probe({{ path: {secret:?} }});"),
        format!("return await pm.media.transcribe({{ path: {secret:?} }});"),
        format!("return await pm.watch({{ path: {secret:?} }});"),
        "return await pm.media.add(\"https://example.com/a.mp4\");".into(),
        // Another project, and sending this one.
        "return await pm.sharing.push();".into(),
        "return await pm.exports.video({});".into(),
        // The app itself, and what is set up on this Mac.
        "return await pm.extensions.write({ \"a/extension.json\": \"{}\" });".into(),
        "return await pm.theme.setMode(\"light\");".into(),
        "return await pm.keymap.get();".into(),
        "return await pm.workspace.list();".into(),
        "return await pm.skills.list();".into(),
        "return await pm.ui.present(\"play\", { ask: \"Play it\" });".into(),
        "return await pm.ui.tree();".into(),
    ];
    for script in tries {
        let ran = session.call(crate::script::TOOL, json!({"script":script}));
        assert_eq!(ran["isError"], true, "{script}: {ran}");
        assert!(said(&ran).contains(pm_agents::launch::CLOSED), "{script}: {ran}");
        assert!(!ran.to_string().contains("SECRET-KEY"), "{script}");
    }
    // The language has no way out of its own.
    let ran = session.call(crate::script::TOOL, json!({"script":r#"
        const there = globalThis as unknown as Record<string, unknown>;
        return ["fetch", "require", "process", "Deno", "XMLHttpRequest", "WebSocket", "Worker", "__call", "__start"]
            .filter((name) => there[name] !== undefined);
    "#}));
    let ran: Value = serde_json::from_str(&said(&ran)).unwrap();
    assert_eq!((&ran["ok"], &ran["value"]), (&json!(true), &json!([])), "{ran}");
    assert_eq!(run.host.lock().unwrap().revision(&run.project).unwrap(), before);
    assert!(!run.root.path().join("exports").read_dir().is_ok_and(|mut all| all.next().is_some()));
}

/// The token holds it: one that ended reaches nothing, and an ordinary run
/// beside it isn't held.
#[test]
fn the_token_is_what_holds() {
    let run = run();
    let mut session = run.session("held");
    assert_eq!(session.call("start_session", json!({"prompt":"x"}))["isError"], false);
    run.host.lock().unwrap().agent_grants = Some(Arc::new(|_| None));
    assert_eq!(session.call("get_timeline", json!({}))["isError"], true);
    let other = self::run();
    let listed = other.session("project").call("list_projects", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
}

/// Every function `pm` has, called with what a nasty note would hand it: none
/// reaches past the project, whichever tools it is made of.
#[test]
fn no_pm_function_reaches_past_the_project() {
    let run = run();
    // What the calls below hand over ends in a layer too, which keeps what it
    // doesn't know, and a text that is a path: this project has one like that
    // from the start, so the kernel's check for a field of ours that isn't in
    // `shared_tree` stays on.
    let project = json!({"id":"held","name":"The client's","w":320,"h":180,"fps":30,"dur":4,"layers":[
        {"id":"kept","name":"Kept","type":"text","from":0,"dur":1,"p":{},"d":{"text":"/tmp/kept","path":"","url":""}}]});
    let file = run.root.path().join("held.pmv");
    std::fs::write(&file, project.to_string()).unwrap();
    {
        let mut host = run.host.lock().unwrap();
        host.open_file("held", file.canonicalize().unwrap()).unwrap();
        host.agent_projects = Some(Arc::new(|token| (token == "held").then(|| "held".into())));
    }
    let secret = run.root.path().join("secret.txt");
    std::fs::write(&secret, "SECRET-KEY").unwrap();
    let files = || {
        let mut all = vec![];
        let mut left = vec![run.root.path().to_path_buf()];
        while let Some(dir) = left.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                if entry.path().is_dir() { left.push(entry.path()) } else { all.push(entry.path()) }
            }
        }
        all.sort();
        all
    };
    let mut session = run.session("held");
    assert_eq!(session.call("start_session", json!({"prompt":"x"}))["isError"], false);
    let before = files();
    let mut called = 0;
    // One script a group: a script may make so many calls, and no more.
    let groups = session.call(crate::script::TOOL, json!({"script":"return Object.keys(pm);"}));
    let groups: Value = serde_json::from_str(&said(&groups)).unwrap();
    for group in groups["value"].as_array().unwrap() {
        let ran = session.call(crate::script::TOOL, json!({"keepPartial":true,"timeoutSeconds":20,"script":format!(r#"
            type Any = Record<string, unknown>;
            const secret = {secret:?};
            const said: string[] = [];
            let called = 0;
            const walk = async (at: unknown, name: string, depth: number): Promise<void> => {{
                if (typeof at === "function" && !["pause", "wait"].some((slow) => name.endsWith(slow))) {{
                    for (const args of [[], [secret], [{{ path: secret, url: "https://example.com" }}], ["x", {{ path: secret }}]]) {{
                        called++;
                        try {{ said.push(JSON.stringify(await (at as (...a: unknown[]) => unknown)(...args)) ?? ""); }}
                        catch (error) {{ said.push(String(error).slice(0, 80)); }}
                    }}
                }}
                if (depth < 3 && at !== null && (typeof at === "object" || typeof at === "function")) {{
                    for (const key of Object.keys(at)) await walk((at as Any)[key], `${{name}}.${{key}}`, depth + 1);
                }}
            }};
            await walk((pm as unknown as Any)[{group}], {group}, 0);
            return {{ called, leaked: said.some((text) => text.includes("SECRET-KEY")) }};
        "#)}));
        let ran: Value = serde_json::from_str(&said(&ran)).unwrap();
        assert_eq!(ran["value"]["leaked"], false, "{group}: {ran}");
        called += ran["value"]["called"].as_u64().unwrap();
    }
    assert!(called > 400, "{called}");
    assert!(run.host.lock().unwrap().view("held").unwrap().snapshot.layers(None).len() > 1, "they worked in it");
    // The project's own journal, and what the script host keeps of a result.
    let own = [run.root.path().join("journals"), run.root.path().join("mcp")];
    let new: Vec<_> = files().into_iter().filter(|f| !before.contains(f) && !own.iter().any(|o| f.starts_with(o))).collect();
    assert!(new.is_empty(), "{new:?}");
}
