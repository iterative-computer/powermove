use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

fn ok(result: Value) -> Value {
    assert_eq!(result["isError"], false, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn fixture_with_project() -> (tempfile::TempDir, Arc<Mutex<Automation>>, String) {
    let root = tempfile::tempdir().unwrap();
    let mut host = Automation::new(root.path().into(), root.path().join("exports")).unwrap();
    let project_id = host
        .create_project(&json!({"name": "Session reuse fixture"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    host.agent_grants = Some(Arc::new(|token| {
        (token == "in-app-token").then(|| ("run-in-app".to_owned(), "project".to_owned()))
    }));
    let pinned = project_id.clone();
    host.agent_projects = Some(Arc::new(move |token| {
        (token == "in-app-token").then(|| pinned.clone())
    }));
    (root, Arc::new(Mutex::new(host)), project_id)
}

#[test]
fn in_app_start_session_always_includes_staging_paths() {
    let (_root, host, _id) = fixture_with_project();
    let mut session = McpSession::new(host);
    session.set_agent_run("in-app-token");

    let started = ok(session.call("start_session", json!({"prompt": "Build an extension"})));
    for key in [
        "workspace",
        "artifactsDirectory",
        "stagingDirectory",
        "apiPackDirectory",
    ] {
        let dir = started[key]
            .as_str()
            .unwrap_or_else(|| panic!("missing {key}: {started}"));
        assert!(Path::new(dir).is_dir(), "{key} is not a dir: {dir}");
    }
    assert!(started["extensionGuide"].is_string(), "{started}");
    assert!(started.get("reused").is_none(), "{started}");
}

#[test]
fn in_app_second_start_session_reuses_active_session_and_preserves_edits() {
    let (_root, host, id) = fixture_with_project();
    let mut session = McpSession::new(host.clone());
    session.set_agent_run("in-app-token");

    let first = ok(session.call("start_session", json!({"prompt": "Initial turn"})));
    ok(session.call(
        "apply_commands",
        json!({"commands": [{"type": "add_layer", "id": "L-kept", "layerType": "solid"}]}),
    ));

    let second = ok(session.call(
        "start_session",
        json!({"prompt": "Resumed or retried turn", "includeExtensionStaging": true}),
    ));
    assert_eq!(second["reused"], true, "{second}");
    assert_eq!(second["runId"], first["runId"]);
    assert_eq!(second["projectId"], first["projectId"]);
    assert_eq!(second["access"], first["access"]);
    assert_eq!(second["workspace"], first["workspace"]);
    assert_eq!(second["artifactsDirectory"], first["artifactsDirectory"]);
    assert_eq!(second["stagingDirectory"], first["stagingDirectory"]);
    assert_eq!(second["apiPackDirectory"], first["apiPackDirectory"]);
    assert_eq!(second["extensionGuide"], first["extensionGuide"]);
    assert_eq!(second["instructions"], first["instructions"]);
    assert!(second["editor"].is_object());
    assert!(second["pm"].is_object());

    // Active transaction/edits were not dropped or reset.
    assert_eq!(
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["id"],
        "L-kept"
    );
    let finished = ok(session.call("finish_session", json!({"commit": true})));
    assert_eq!(finished["changed"], true);
}

#[test]
fn external_client_still_rejects_second_start_session() {
    let (_root, host, _id) = fixture_with_project();
    let mut external = McpSession::new(host);

    let before = external.call("get_project_state", json!({}));
    assert_eq!(before["isError"], true);
    assert_eq!(
        before["content"][0]["text"],
        "Call start_session before using Powermove tools."
    );

    ok(external.call("start_session", json!({"prompt": "External client"})));
    let second = external.call("start_session", json!({"prompt": "Second start"}));
    assert_eq!(second["isError"], true, "{second}");
    assert_eq!(
        second["content"][0]["text"],
        "Finish the current MCP session first."
    );
}

#[test]
fn in_app_agent_auto_starts_on_direct_run_script_and_exposes_staging() {
    let (_root, host, id) = fixture_with_project();
    let mut session = McpSession::new(host.clone());
    session.set_agent_run("in-app-token");

    let script_out = ok(session.call(
        "run_script",
        json!({
            "script": "const paths = await pm.extensions.staging();\nawait pm.layers.add('solid', { name: 'AutoStarted' });\nreturn paths;"
        }),
    ));
    assert_eq!(script_out["ok"], true, "{script_out}");
    let paths = &script_out["value"];
    for key in [
        "workspace",
        "stagingDirectory",
        "apiPackDirectory",
        "artifactsDirectory",
    ] {
        let dir = paths[key]
            .as_str()
            .unwrap_or_else(|| panic!("missing {key}: {paths}"));
        assert!(Path::new(dir).is_dir(), "{key} is not a dir: {dir}");
    }
    assert_eq!(
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["name"],
        "AutoStarted"
    );

    // Calling start_session afterwards reuses the auto-started session.
    let reused = ok(session.call("start_session", json!({"prompt": "Late start"})));
    assert_eq!(reused["reused"], true, "{reused}");
    assert_eq!(reused["workspace"], paths["workspace"]);
    assert_eq!(reused["stagingDirectory"], paths["stagingDirectory"]);
    assert_eq!(reused["apiPackDirectory"], paths["apiPackDirectory"]);
    assert_eq!(reused["artifactsDirectory"], paths["artifactsDirectory"]);
}

#[test]
fn in_app_agent_without_project_auto_starts_in_app_context() {
    let root = tempfile::tempdir().unwrap();
    let mut host = Automation::new(root.path().into(), root.path().join("exports")).unwrap();
    host.agent_grants = Some(Arc::new(|token| {
        (token == "app-token").then(|| ("run-app".to_owned(), "project".to_owned()))
    }));
    let host = Arc::new(Mutex::new(host));
    let mut session = McpSession::new(host);
    session.set_agent_run("app-token");

    let script_out = ok(session.call(
        "run_script",
        json!({"script": "return await pm.extensions.staging();"}),
    ));
    assert_eq!(script_out["ok"], true, "{script_out}");
    let paths = &script_out["value"];
    for key in [
        "workspace",
        "stagingDirectory",
        "apiPackDirectory",
        "artifactsDirectory",
    ] {
        let dir = paths[key]
            .as_str()
            .unwrap_or_else(|| panic!("missing {key}: {paths}"));
        assert!(Path::new(dir).is_dir(), "{key} is not a dir: {dir}");
    }
    let reused = ok(session.call("start_session", json!({"prompt": "App check"})));
    assert_eq!(reused["reused"], true, "{reused}");
    assert_eq!(reused["projectId"], "powermove-global");
}
