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
if len(sys.argv) > 1 and sys.argv[1] == "auth":
    print(json.dumps([{"id":"opencode","name":"OpenCode","connections":[{"type":"credential","id":"c","label":"Me","method":"oauth"}]}]))
    sys.exit(0)
record = {"env": os.environ.get("OPENCODE_CONFIG_CONTENT", ""), "configs": [], "session": None}
def options(model):
    if model == "opencode-go/fast":
        return [{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": "default", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}, {"value": "max", "name": "Max"}, {"value": "default", "name": "Default"}]}]
    if model == "other/model":
        return [{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": "default", "options": [{"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}, {"value": "default", "name": "Default"}]}]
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
        result = {"sessionId": "ses_1", "configOptions": [{"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "opencode-go/fast", "options": [{"value": "opencode-go/fast", "name": "OpenCode Go / Fast"}, {"value": "other/model", "name": "Other / Model"}, {"value": "plain/model", "name": "Plain / Model"}]}] + options("opencode-go/fast")}
    elif method == "session/set_config_option":
        record["configs"].append(message.get("params"))
        if message["params"].get("configId") == "model":
            result = {"configOptions": options(message["params"].get("value"))}
        else:
            result = {"configOptions": []}
    elif method == "session/prompt":
        if os.environ.get("OPENCODE_RECORD"):
            with open(os.environ["OPENCODE_RECORD"], "w") as file:
                json.dump(record, file)
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ses_1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OK"}}}}), flush=True)
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#;

fn environment(temp: &Temp) -> (Environment, std::path::PathBuf) {
    let script = temp.0.join("opencode");
    fs::write(&script, FAKE).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let record = temp.0.join("record.json");
    let environment = Environment {
        profile: temp.0.join("profile"),
        executable: "/bin/false".into(),
        vars: BTreeMap::from([
            (
                "OPENCODE_BINARY".into(),
                script.to_string_lossy().into_owned(),
            ),
            (
                "OPENCODE_RECORD".into(),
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
        model: Some("other/model".into()),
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
    while accounts.status(Provider::Opencode).state == State::Checking
        || accounts.finding_models(Provider::Opencode)
    {
        assert!(
            Instant::now() < deadline,
            "OpenCode account check timed out"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn opencode_status_and_models_come_from_its_cli_and_acp_session() {
    let temp = Temp::new();
    let (environment, _) = environment(&temp);
    let accounts = Accounts::new(environment, Arc::new(|_| Ok(())), Arc::new(|| {}));
    accounts.refresh(Provider::Opencode);
    wait_accounts(&accounts);
    let status = accounts.status(Provider::Opencode);
    assert_eq!(status.state, State::Connected);
    assert_eq!(
        status.detail.as_deref(),
        Some("Signed in with OpenCode: OpenCode.")
    );
    let models = accounts.models(Provider::Opencode);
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
                "opencode-go/fast",
                Some("OpenCode Go"),
                "Fast",
                true,
                vec!["low".into(), "high".into(), "max".into(), "default".into()],
                Some("default"),
            ),
            (
                "other/model",
                Some("Other"),
                "Model",
                false,
                vec!["medium".into(), "high".into(), "default".into()],
                Some("default"),
            ),
            ("plain/model", Some("Plain"), "Model", false, vec![], None),
        ]
    );
}

#[test]
fn opencode_launch_attaches_powermove_mcp_and_editor_permissions() {
    let temp = Temp::new();
    let (environment, record) = environment(&temp);
    let workspace = temp.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let mut request = request(&workspace, Provider::Opencode, Access::Editor);
    request.effort = Some("high".into());
    let handle = launch::launch(&environment, request).unwrap();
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
    assert_eq!(record["session"]["mcpServers"][0]["name"], "powermove");
    assert_eq!(record["configs"][0]["configId"], "model");
    assert_eq!(record["configs"][0]["value"], "other/model");
    assert_eq!(record["configs"][1]["configId"], "effort");
    assert_eq!(record["configs"][1]["value"], "high");
    let config: Value = serde_json::from_str(record["env"].as_str().unwrap()).unwrap();
    let permissions = config["permissions"].as_array().unwrap();
    assert!(permissions.iter().any(|rule| {
        rule["action"] == "*" && rule["resource"] == "*" && rule["effect"] == "deny"
    }));
    assert!(permissions.iter().any(|rule| {
        rule["action"] == "powermove_*" && rule["effect"] == "allow"
    }));
    assert!(permissions.iter().any(|rule| {
        rule["action"] == "skill" && rule["effect"] == "allow"
    }));
    assert!(
        workspace
            .join(".opencode/skills/dialogue-pass/SKILL.md")
            .is_file()
    );
}

#[test]
fn opencode_project_launch_converts_user_mcp_servers() {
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
        request(&workspace, Provider::Opencode, Access::Project),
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
    assert!(warnings.iter().any(|w| w.contains("remote") && w.contains("SSE")));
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
    let config: Value = serde_json::from_str(record["env"].as_str().unwrap()).unwrap();
    let permissions = config["permissions"].as_array().unwrap();
    assert!(permissions.iter().any(|rule| {
        rule["action"] == "external_directory" && rule["effect"] == "deny"
    }));
    assert!(permissions.iter().any(|rule| {
        rule["action"] == "shell" && rule["effect"] == "ask"
    }));
}
