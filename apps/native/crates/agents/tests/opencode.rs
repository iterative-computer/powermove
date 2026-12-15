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
        result = {"sessionId": "ses_1", "configOptions": [{"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "opencode-go/fast", "options": [{"value": "opencode-go/fast", "name": "OpenCode / Fast"}, {"value": "other/model", "name": "Other / Model"}]}]}
    elif method == "session/set_config_option":
        record["configs"].append(message.get("params"))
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
        vars: BTreeMap::from([
            (
                "OPENCODE_BINARY".into(),
                script.to_string_lossy().into_owned(),
            ),
            (
                "OPENCODE_RECORD".into(),
                record.to_string_lossy().into_owned(),
            ),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ]),
        ..Default::default()
    };
    (environment, record)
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
        .map(|model| (model.id.as_str(), model.label.as_str(), model.default))
        .collect();
    assert_eq!(
        listed,
        [
            ("opencode-go/fast", "OpenCode / Fast", true),
            ("other/model", "Other / Model", false)
        ]
    );
}

#[test]
fn opencode_launch_attaches_powermove_mcp_and_editor_permissions() {
    let temp = Temp::new();
    let (environment, record) = environment(&temp);
    let workspace = temp.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let handle = launch::launch(
        &environment,
        Request {
            run: "run".into(),
            prompt: "Say OK".into(),
            provider: Provider::Opencode,
            model: Some("other/model".into()),
            effort: None,
            access: Access::Editor,
            approval: ApprovalMode::Auto,
            computer_consent: false,
            workspace: workspace.clone(),
            images: vec![],
            role: None,
            files: vec![],
            project: None,
        },
    )
    .unwrap();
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
    let config: Value = serde_json::from_str(record["env"].as_str().unwrap()).unwrap();
    let permissions = config["permissions"].as_array().unwrap();
    assert!(permissions.iter().any(|rule| {
        rule["action"] == "*" && rule["resource"] == "*" && rule["effect"] == "deny"
    }));
    assert!(
        permissions
            .iter()
            .any(|rule| { rule["action"] == "powermove_*" && rule["effect"] == "allow" })
    );
}
