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
    let expected = expected_catalog();
    for tool in expected["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let (tool, live) = (tool.clone(), pm_mcp::catalog::spec(name));
        cases.push(Case::new(format!("catalog::{name}"), move || {
            exact(&tool, live.unwrap_or(&Value::Null))
        }));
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
    // Agents' project notes have no tool and no place in the project's state.
    cases.push(Case::new("catalog::no_project_notes", || {
        let mut f = crate::fixture::Fixture::new()?;
        let before = f.document()?;
        let revision = f.revision();
        let result = f.session.call("project_memory", json!({"operation":"list"}));
        if result["isError"] != true || pm_mcp::catalog::spec("project_memory").is_some() {
            return Err("the project notes tool is still available".into());
        }
        if f.call("get_project_state", json!({}))?.get("memory").is_some() {
            return Err("project state still includes agent notes".into());
        }
        if f.document()? != before || f.revision() != revision {
            return Err("inspection changed authored state".into());
        }
        Ok(())
    }));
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
