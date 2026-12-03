//! Several videos in one project: apply_commands adds or duplicates a
//! composition, and compositionId edits it without opening it.
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn compositions_are_added_and_duplicated_by_command() {
    let root = tempfile::tempdir().unwrap();
    let mut host = Automation::new(root.path().into(), root.path().join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic variants","duration":10}))
        .unwrap();
    let host = Arc::new(Mutex::new(host));
    let mut s = McpSession::new(host);
    ok(s.call("start_session", json!({"prompt":"Variants"})));
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"title","layerType":"solid","from":0,"duration":10}]}),
    ));
    let state = ok(s.call("get_project_state", json!({})));
    let main = state["compositions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["open"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let added = ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_composition","id":"vertical","name":"Vertical","width":1080,"height":1920,"duration":6},
        {"type":"duplicate_composition","target":main,"id":"cutdown"}]})));
    assert_eq!(added["newIds"], json!(["vertical", "cutdown"]), "{added}");

    // Edit the new compositions without opening them.
    ok(s.call(
        "apply_commands",
        json!({"compositionId":"vertical","commands":[
        {"type":"add_layer","id":"card","layerType":"solid","from":0,"duration":6}]}),
    ));
    let state = ok(s.call("get_project_state", json!({})));
    let comps = state["compositions"].as_array().unwrap();
    let comp = |id: &str| comps.iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(comp(&main)["open"], true);
    let vertical = comp("vertical");
    let size = |c: &Value| (c["width"].as_f64(), c["height"].as_f64());
    assert_eq!(size(&vertical), (Some(1080.), Some(1920.)), "{vertical}");
    assert_eq!(vertical["layerCount"], 1);
    assert_eq!(comp("cutdown")["layerCount"], 1);
    let mut layers = |id: &str| {
        let state = ok(s.call("get_project_state", json!({"compositionId":id})));
        state["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(layers("vertical"), ["card"]);
    let copied = layers("cutdown");
    assert_eq!(copied.len(), 1);
    assert_ne!(copied[0], "title", "a duplicate's layers get new ids");
    for bad in [
        json!({"type":"add_composition","id":""}),
        json!({"type":"add_composition","width":0}),
        json!({"type":"add_composition","fps":0}),
        json!({"type":"add_composition","duration":-1}),
    ] {
        let refused = s.call("apply_commands", json!({"commands":[bad]}));
        assert_eq!(refused["isError"], true, "{bad}: {refused}");
    }
}
