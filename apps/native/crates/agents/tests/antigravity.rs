mod support;
use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    account::{Accounts, State},
    launch::{self, Environment, Request},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use support::Temp;

const FAKE: &str = r#"#!/usr/bin/python3
import json, os, sys
if len(sys.argv) > 1 and sys.argv[1] == "login":
    print("Signed in as person@example.invalid (Google OAuth).")
    sys.exit(0)
if len(sys.argv) > 1 and sys.argv[1] == "conversations":
    if os.environ.get("ANTIGRAVITY_RECORD"):
        with open(os.environ["ANTIGRAVITY_RECORD"] + ".cleanup", "w") as file:
            file.write(" ".join(sys.argv[1:]))
    sys.exit(0)
record = {"configs": [], "session": None}
model_option = {"id":"model","name":"Model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"},{"value":"claude-opus-5-5","name":"Claude Opus 5.5"}]}
def options(model):
    if model == "gemini-4-neon":
        return [{"id":"thought_level","name":"Thinking Level","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"},{"value":"xhigh","name":"Extra"}]}]
    if model == "claude-opus-5-5":
        return [{"id":"thought_level","name":"Thinking Level","category":"thought_level","type":"select","currentValue":"medium","options":[{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"}]}]
    return []
for line in sys.stdin:
    try:
        message = json.loads(line)
    except Exception:
        continue
    if "id" not in message:
        continue
    method = message.get("method")
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {}}
    elif method == "session/new":
        record["session"] = message.get("params")
        result = {"sessionId": "ses_1", "configOptions": [model_option] + options("gemini-4-neon")}
    elif method == "session/set_config_option":
        params = message.get("params") or {}
        record["configs"].append(params)
        if params.get("configId") == "model":
            result = {"configOptions": [model_option] + options(params.get("value"))}
        else:
            result = {"configOptions": [model_option] + options("gemini-4-neon")}
    elif method == "session/close":
        result = {}
    elif method == "session/prompt":
        if os.environ.get("ANTIGRAVITY_RECORD"):
            with open(os.environ["ANTIGRAVITY_RECORD"], "w") as file:
                json.dump(record, file)
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ses_1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OK"}}}}), flush=True)
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#;

fn environment(temp: &Temp) -> (Environment, std::path::PathBuf) {
    let script = temp.0.join("agy");
    fs::write(&script, FAKE).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let record = temp.0.join("record.json");
    let environment = Environment {
        profile: temp.0.join("profile"),
        executable: "/bin/false".into(),
        vars: BTreeMap::from([
            (
                "ANTIGRAVITY_BINARY".into(),
                script.to_string_lossy().into_owned(),
            ),
            (
                "ANTIGRAVITY_RECORD".into(),
                record.to_string_lossy().into_owned(),
            ),
            ("HOME".into(), temp.0.display().to_string()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ]),
        ..Default::default()
    };
    (environment, record)
}

fn request(workspace: &std::path::Path, provider: Provider, access: Access) -> Request {
    Request {
        run: "run".into(),
        prompt: "Say OK".into(),
        provider,
        model: Some("claude-opus-5-5".into()),
        effort: None,
        access,
        approval: ApprovalMode::Auto,
        computer_consent: false,
        workspace: workspace.to_owned(),
        images: vec![],
        role: None,
        files: vec![],
        project: None,
    }
}

fn wait_accounts(accounts: &Accounts) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while accounts.status(Provider::Antigravity).state == State::Checking
        || accounts.finding_models(Provider::Antigravity)
    {
        assert!(
            Instant::now() < deadline,
            "Antigravity account check timed out"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn antigravity_status_and_models_come_from_its_cli_and_acp_session() {
    let temp = Temp::new();
    let (environment, record) = environment(&temp);
    let accounts = Accounts::new(environment, Arc::new(|_| Ok(())), Arc::new(|| {}));
    accounts.refresh(Provider::Antigravity);
    wait_accounts(&accounts);
    let status = accounts.status(Provider::Antigravity);
    assert_eq!(status.state, State::Connected);
    assert_eq!(
        status.detail.as_deref(),
        Some("Signed in with Antigravity: person@example.invalid.")
    );
    let cleanup = fs::read_to_string(record.with_extension("json.cleanup")).unwrap();
    assert!(cleanup.contains("conversations clean -y ses_1"), "{cleanup}");
    let models = accounts.models(Provider::Antigravity);
    let listed: Vec<_> = models
        .iter()
        .map(|model| {
            (
                model.id.as_str(),
                model.group.as_deref(),
                model.label.as_str(),
                model.default,
                model.efforts.clone(),
                model.default_effort.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                "gemini-4-neon",
                Some("Google"),
                "Gemini 4 Neon",
                true,
                vec![
                    "default".into(),
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into()
                ],
                Some("default"),
            ),
            (
                "claude-opus-5-5",
                Some("Anthropic"),
                "Claude Opus 5.5",
                false,
                vec![
                    "default".into(),
                    "low".into(),
                    "medium".into(),
                    "high".into()
                ],
                Some("default"),
            ),
        ]
    );
}

#[test]
fn antigravity_launch_attaches_powermove_mcp_mode_and_skills() {
    let temp = Temp::new();
    let (environment, record) = environment(&temp);
    let workspace = temp.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let mut req = request(&workspace, Provider::Antigravity, Access::Editor);
    req.effort = Some("low".into());
    let handle = launch::launch(&environment, req).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut session = None;
    let mut result = None;
    while Instant::now() < deadline && result.is_none() {
        match handle.try_event() {
            Ok(Event::Session { id, .. }) => session = Some(id),
            Ok(Event::Completed { result: done, .. }) => result = Some(done),
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
        }
    }
    assert_eq!(session.as_deref(), Some("ses_1"));
    assert!(matches!(
        result,
        Some(RunResult::Success { ref text, access: Access::Editor, .. }) if text == "OK"
    ));
    let record: Value = serde_json::from_str(&fs::read_to_string(record).unwrap()).unwrap();
    assert_eq!(
        record["session"]["cwd"],
        workspace.to_string_lossy().as_ref()
    );
    assert_eq!(record["session"]["mcpServers"].as_array().unwrap().len(), 1);
    assert_eq!(record["session"]["mcpServers"][0]["name"], "powermove");
    let configs = record["configs"].as_array().unwrap();
    let config = |id: &str| {
        configs
            .iter()
            .find(|entry| entry["configId"] == id)
            .unwrap()["value"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(config("model"), "claude-opus-5-5");
    assert_eq!(config("thought_level"), "low");
    assert_eq!(config("mode"), "default");
    assert!(
        workspace
            .join(".agents/skills/dialogue-pass/SKILL.md")
            .is_file()
    );
}

#[test]
fn antigravity_project_launch_converts_user_mcp_servers() {
    let temp = Temp::new();
    let (environment, record) = environment(&temp);
    fs::write(
        temp.0.join(".claude.json"),
        serde_json::json!({"mcpServers": {
            "fixture": {"command": "fixture-only-never-execute", "args": ["--flag"], "env": {"MODE": "test"}},
            "remote": {"type": "sse", "url": "https://example.invalid/sse"}
        }})
        .to_string(),
    )
    .unwrap();
    fs::create_dir_all(temp.0.join(".codex")).unwrap();
    fs::write(
        temp.0.join(".codex/config.toml"),
        "[mcp_servers.codex-fixture]\nurl = 'https://example.invalid/mcp'\nhttp_headers = { Authorization = 'Bearer token' }\n",
    )
    .unwrap();
    let workspace = temp.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let handle = launch::launch(
        &environment,
        request(&workspace, Provider::Antigravity, Access::Project),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut warnings = Vec::new();
    let mut result = None;
    while Instant::now() < deadline && result.is_none() {
        match handle.try_event() {
            Ok(Event::Warning(warning)) => warnings.push(warning),
            Ok(Event::Completed { result: done, .. }) => result = Some(done),
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
        }
    }
    assert!(matches!(result, Some(RunResult::Success { ref text, .. }) if text == "OK"));
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("remote") && w.contains("SSE"))
    );
    let record: Value = serde_json::from_str(&fs::read_to_string(record).unwrap()).unwrap();
    let servers = record["session"]["mcpServers"].as_array().unwrap();
    let by_name = |name: &str| {
        servers
            .iter()
            .find(|server| server["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(by_name("powermove")["command"], "/bin/false");
    let fixture = by_name("fixture");
    assert_eq!(fixture["command"], "fixture-only-never-execute");
    assert_eq!(fixture["args"], serde_json::json!(["--flag"]));
    assert_eq!(
        fixture["env"],
        serde_json::json!([{"name": "MODE", "value": "test"}])
    );
    let codex = by_name("codex-fixture");
    assert_eq!(codex["type"], "http");
    assert_eq!(codex["url"], "https://example.invalid/mcp");
    assert_eq!(
        codex["headers"],
        serde_json::json!([{"name": "Authorization", "value": "Bearer token"}])
    );
    assert!(servers.iter().all(|server| server["name"] != "remote"));
    let configs = record["configs"].as_array().unwrap();
    let mode = configs
        .iter()
        .find(|entry| entry["configId"] == "mode")
        .unwrap();
    assert_eq!(mode["value"], "accept-edits");
    assert!(
        !configs
            .iter()
            .any(|entry| entry["configId"] == "thought_level")
    );
}
