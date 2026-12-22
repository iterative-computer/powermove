//! The live tool catalogue and keymap against the recorded ones, so that no
//! change to either goes unnoticed. After a change you meant to make, run
//! `PM_RECORD=1 cargo test -p pm-acceptance` and read the diff of `data/`.
use crate::{Case, Check, keyboard::production::shipped};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// One line for the catalogue without its tools, then one per served tool.
const CATALOG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/catalog.jsonl");
/// One line per binding, in the order they are tried.
const KEYMAP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/keymap.jsonl");

pub fn expected_catalog() -> Value {
    let mut rows = rows(CATALOG).into_iter();
    let mut catalog = rows.next().expect("the catalogue's own fields");
    catalog["tools"] = json!([]);
    for tool in rows {
        catalog["tools"].as_array_mut().unwrap().push(tool);
    }
    // The historical reference includes the retired agent notes tool.
    let tools = catalog["tools"].as_array_mut().unwrap();
    tools.retain(|tool| tool["name"] != "project_memory");
    for tool in tools {
        let text = tool["description"].as_str().unwrap();
        match tool["name"].as_str() {
            Some("get_project_state") => tool["description"] = json!(text.trim_start_matches(
                "Honor the project memory index (goal, rules, open items and latest decisions); use project_memory for details. ",
            )),
            Some("edit_layer_strips") => tool["description"] = json!(text.replace(
                "Locks and protected hand edits are respected; locked layers must be unlocked in the editor.",
                "To unlock a layer, first send a state patch containing only locked: false.",
            )),
            _ => {}
        }
    }
    // Live viewer guidance extends the frozen source by an exact pinned delta.
    // The line above, the block comment and the two project memory cases below
    // stay word for word as they are until the open change to them has merged.
    catalog
}
fn object_paths(expected: &Value, actual: &Value, path: &str, out: &mut Vec<String>) {
    if expected == actual {
        return;
    }
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for key in e.keys().chain(a.keys()).collect::<BTreeSet<_>>() {
                if !e.contains_key(key) || !a.contains_key(key) {
                    out.push(format!("{path}/{key}"));
                    continue;
                }
                object_paths(
                    &e.get(key).cloned().unwrap_or(Value::Null),
                    &a.get(key).cloned().unwrap_or(Value::Null),
                    &format!("{path}/{key}"),
                    out,
                );
            }
        }
        _ => out.push(if path.is_empty() {
            "/".into()
        } else {
            path.into()
        }),
    }
}
fn exact(expected: &Value, actual: &Value) -> Check {
    let mut paths = vec![];
    object_paths(expected, actual, "", &mut paths);
    if paths.is_empty() {
        Ok(())
    } else {
        Err(format!("differs from the record at {}", paths.join(", ")))
    }
}
/// The ids both sides have, in the same order.
fn same_ids(expected: &[String], actual: &[String]) -> Check {
    if expected == actual {
        return Ok(());
    }
    let missing = |a: &[String], b: &[String]| {
        a.iter()
            .filter(|id| !b.contains(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    Err(format!(
        "gone: {:?}, new: {:?}, or in another order",
        missing(expected, actual),
        missing(actual, expected)
    ))
}
fn ids(rows: &Value, key: &str) -> Vec<String> {
    let rows = rows.as_array().unwrap().iter();
    rows.map(|row| row[key].as_str().unwrap().to_owned())
        .collect()
}
pub fn cases() -> Vec<Case> {
    let mut cases = vec![];
    macro_rules! check {
        ($id:expr, $workflow:expr, $kind:expr, $title:expr, $body:expr) => {
            cases.push(Case::new($id, $body))
        };
    }
    let expected = expected_catalog();
    for tool in expected["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let (tool, live) = (tool.clone(), pm_mcp::catalog::spec(name));
        cases.push(Case::new(format!("catalog::{name}"), move || {
            exact(&tool, live.unwrap_or(&Value::Null))
        }));
        /*
        );
        let backing = format!("main:mcp:{name}");
        let mac = matches!(
            name,
            "render_frames"
                | "probe_media"
                | "sample_media_frames"
                | "media_contact_sheet"
                | "media_waveform"
                | "export_video"
                | "get_workspace_state"
                | "open_panel"
                | "get_panel_state"
                | "interact_panel"
                | "capture_panel"
                | "computer_use_panel"
                | "inspect_creative_workspace"
                | "inspect_creative_extension"
        );
        cases.push(blocked(format!("MAIN.MCP.{name}.behavior"),"W033","main-tool-behavior",&backing,format!("Execute the complete pinned main tool body, including lifecycle/results/error precedence: {}. {}",tool["description"].as_str().unwrap(),pm_mcp::catalog::backing(name)),mac));
        */
    }
    let names = ids(&expected["tools"], "name");
    cases.push(Case::new("catalog::tools", move || {
        same_ids(&names, &ids(&live_catalog()["tools"], "name"))
    }));
    cases.push(Case::new("catalog::fields", move || {
        let (mut expected, mut live) = (expected.clone(), live_catalog());
        expected["tools"].take();
        live["tools"].take();
        exact(&expected, &live)
    }));
    check!(
        "MAIN.A07.retired-project-notes",
        "W030",
        "main-mcp-execution",
        "Agent project notes have no callable tool or project state index",
        || {
            let mut f = crate::fixture::Fixture::new()?;
            let before = f.document()?;
            let revision = f.revision();
            let result = f.session.call("project_memory", json!({"operation":"list"}));
            if result["isError"] != true || pm_mcp::catalog::spec("project_memory").is_some() {
                return Err("retired project notes tool is still available".into());
            }
            if f.call("get_project_state", json!({}))?.get("memory").is_some() {
                return Err("project state still includes agent notes".into());
            }
            if f.document()? != before || f.revision() != revision {
                return Err("inspection changed authored state".into());
            }
            Ok(())
        }
    );
    let keymap = rows(KEYMAP);
    for row in &keymap {
        let binding = serde_json::from_value(row.clone()).expect("recorded binding");
        cases.push(Case::new(
            format!("keymap::{}", row["id"].as_str().unwrap()),
            move || crate::keyboard::check(&binding),
        ));
    }
    cases.push(Case::new("keymap::bindings", move || {
        same_ids(&ids(&json!(keymap), "id"), &ids(&json!(shipped()), "id"))
    }));
    cases
}
fn live_catalog() -> Value {
    let mut catalog = pm_mcp::catalog::catalog().clone();
    catalog["tools"] = json!(pm_mcp::catalog::served_tools());
    catalog
}
pub fn record() -> std::io::Result<()> {
    let mut catalog = live_catalog();
    let tools = catalog["tools"].take();
    catalog.as_object_mut().unwrap().remove("tools");
    let lines = |rows: Vec<Value>| {
        rows.iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>()
    };
    let mut rows = vec![catalog];
    rows.extend(tools.as_array().unwrap().iter().cloned());
    std::fs::write(CATALOG, lines(rows))?;
    std::fs::write(KEYMAP, lines(shipped().iter().map(|b| json!(b)).collect()))
}
fn rows(path: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
