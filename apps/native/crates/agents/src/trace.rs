//! Frozen, bounded activity presentation from agent-tools/trace-format.ts.
use crate::text;
use serde_json::{Value, json};
pub fn truncate(s: &str, limit: usize) -> String {
    let mut n = 0;
    s.chars()
        .take_while(|c| {
            n += c.len_utf16();
            n <= limit
        })
        .collect()
}
fn clean(s: &str) -> String {
    s.chars()
        .filter(
            |c| !matches!(*c,'\0'..='\u{8}'|'\u{b}'|'\u{c}'|'\u{e}'..='\u{1f}'|'\u{7f}'..='\u{9f}'),
        )
        .collect()
}
pub fn fragment(v: &Value) -> String {
    truncate(&clean(v.as_str().unwrap_or("")), 2000)
}
pub fn label(name: &str) -> String {
    let clean = name.chars().filter(|c| !c.is_control()).collect::<String>();
    let clean = clean.trim();
    let key = clean.to_lowercase();
    let known = match key.as_str() {
        "read" | "read_file" => "Read",
        "edit" | "multiedit" | "edit_file" => "Edit",
        "write" | "write_file" => "Write",
        "bash" | "shell" => "Run",
        "grep" | "glob" | "grep_files" | "glob_files" => "Search",
        "ls" => "List",
        "websearch" | "web_search" => "Search web",
        "webfetch" | "web_fetch" => "Fetch",
        "ask_user_question" => "Ask",
        "agent" | "task" => "Agent",
        "skill" => "Skill",
        "mcp" => "MCP",
        "todowrite" => "Plan",
        "notebookedit" => "Edit notebook",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    let name = if key.starts_with("mcp__") {
        clean.splitn(3, "__").nth(2).unwrap_or(clean)
    } else {
        clean
    };
    let chars = name.chars().collect::<Vec<_>>();
    let mut words = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == '-' {
            words.push(' ');
            continue;
        }
        if i > 0
            && c.is_uppercase()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_ascii_digit()
                || chars[i - 1].is_uppercase()
                    && chars.get(i + 1).is_some_and(|c| c.is_lowercase()))
        {
            words.push(' ');
        }
        words.extend(c.to_lowercase());
    }
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    let result = if let Some(c) = chars.next() {
        c.to_uppercase().collect::<String>() + chars.as_str()
    } else {
        "Tool".into()
    };
    truncate(&result, 40)
}
pub fn detail(name: &str, input: &Value) -> String {
    if !input.is_object() {
        return String::new();
    }
    let lower = name.trim().to_lowercase();
    let short = if lower.starts_with("mcp__") {
        lower.splitn(3, "__").nth(2).unwrap_or(&lower)
    } else {
        lower.as_str()
    };
    if matches!(short, "run_script" | "script") {
        let label = text(input, "label");
        let chosen = if !label.is_empty() {
            label
        } else {
            text(input, "description")
        };
        return truncate(
            &clean(&chosen.replace("\r\n", "\n").replace('\r', "\n")).replace('\n', " ⏎ "),
            200,
        );
    }
    let d = match short {
        "bash" | "shell" => text(input, "command"),
        "read" | "edit" | "write" | "multiedit" | "notebookedit" => text(input, "file_path"),
        "read_file" | "edit_file" | "write_file" => text(input, "path"),
        "grep" | "grep_files" => {
            let p = if !text(input, "pattern").is_empty() {
                text(input, "pattern")
            } else {
                text(input, "query")
            };
            let path = text(input, "path");
            if !p.is_empty() && !path.is_empty() {
                format!("{p} in {path}")
            } else {
                p
            }
        }
        "glob" | "glob_files" => text(input, "pattern"),
        "websearch" | "web_search" => text(input, "query"),
        "webfetch" | "web_fetch" => text(input, "url"),
        "agent" | "task" => {
            let desc = text(input, "description");
            if !desc.is_empty() {
                desc
            } else {
                text(input, "prompt")
            }
        }
        _ => String::new(),
    };
    let d = if !d.is_empty() {
        d
    } else {
        [
            "label",
            "command",
            "file_path",
            "path",
            "query",
            "url",
            "description",
        ]
        .iter()
        .find_map(|k| input[k].as_str().filter(|s| !s.is_empty()))
        .or_else(|| {
            input
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "script" | "code"))
                .find_map(|(_, v)| v.as_str().filter(|s| !s.is_empty()))
        })
        .unwrap_or("")
        .into()
    };
    truncate(
        &clean(&d.replace("\r\n", "\n").replace('\r', "\n")).replace('\n', " ⏎ "),
        200,
    )
}
fn output_text(v: &Value) -> String {
    match v {
        Value::String(v) => v.clone(),
        Value::Bool(_) | Value::Number(_) => v.to_string(),
        Value::Array(a) => a
            .iter()
            .map(output_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(_) => [
            "error",
            "aggregated_output",
            "aggregatedOutput",
            "output",
            "content",
            "text",
            "message",
            "status",
        ]
        .iter()
        .map(|k| output_text(&v[k]))
        .find(|s| !s.is_empty())
        .unwrap_or_default(),
        _ => String::new(),
    }
}
/// The calls of a script's trace that travel whole beside its cut output.
const SCRIPT_STEPS: usize = 24;
/// What a call did that its output, once `excerpt` cuts it, can't say, read
/// from its whole reply. A script's: whether it succeeded and changed the
/// project, its first calls as its trace says them ("Watched IMG_6475.MOV
/// 0:00–0:10 · 31 frames · with sound") and how many it made, its Undo, its
/// error and failing call, and the project memory notes it added, updated
/// or removed, in order, by note id. A script that failed still counts the
/// notes it committed first, since a rollback leaves memory alone. A
/// project_memory call's: the note it changed; a removal's reply names no
/// note, so its id comes from the call. None for any other call.
pub fn effects(tool: &str, input: &Value, output: &Value) -> Option<Value> {
    let text = output_text(output);
    let text = text.trim();
    let reply = serde_json::from_str::<Value>(text)
        .ok()
        .or_else(|| serde_json::from_str::<Value>(&text[text.find('{')?..]).ok())?;
    if let Some(calls) = reply["trace"].as_array() {
        let memory: Vec<Value> = calls
            .iter()
            .filter(|call| call["ok"] != false)
            .filter_map(|call| call.get("memory").filter(|m| m.is_object()).cloned())
            .collect();
        let words = |v: &Value, limit: usize| v.as_str().map(|s| json!(truncate(s, limit)));
        let steps: Vec<Value> = calls
            .iter()
            .take(SCRIPT_STEPS)
            .map(|call| {
                let mut step = json!({"ok": call["ok"] != false});
                for (key, limit) in [("label", 160), ("op", 80), ("tool", 80)] {
                    if let Some(text) = words(&call[key], limit) {
                        step[key] = text;
                    }
                }
                if call["durationMs"].is_number() {
                    step["durationMs"] = call["durationMs"].clone();
                }
                step
            })
            .collect();
        let mut done = json!({"ok": reply["ok"] == true, "changed": reply["changed"] == true,
            "memory": memory, "trace": steps, "count": calls.len()});
        for key in ["undo", "error"] {
            if let Some(text) = words(&reply[key], 600) {
                done[key] = text;
            }
        }
        if let Some(failed) = reply.get("failedCall").filter(|f| f.is_object()) {
            let mut call = json!({});
            for key in ["label", "op", "tool", "error"] {
                if let Some(text) = words(&failed[key], 600) {
                    call[key] = text;
                }
            }
            if let Some(shape) = failed.get("argsShape") {
                call["argsShape"] = shape.clone();
            }
            done["failedCall"] = call;
        }
        return Some(done);
    }
    let lower = tool.trim().to_lowercase();
    // Aero asks for project memory as `project` with op `memory`.
    let args = match lower.rsplit("__").next().unwrap_or(&lower) {
        "project_memory" => input,
        "project" if input["op"] == "memory" => &input["args"],
        _ => return None,
    };
    if reply["ok"] != true {
        return None;
    }
    let change = match args["operation"].as_str()? {
        "remove" => json!({"operation": "remove", "id": args["id"].as_str()?}),
        operation @ ("add" | "update") => json!({
            "operation": operation,
            "id": reply["entry"]["id"].as_str()?,
            "text": reply["entry"]["text"].as_str()?,
        }),
        _ => return None,
    };
    Some(json!({"memory": [change]}))
}
pub fn excerpt(v: &Value) -> String {
    let raw = output_text(v)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', " ");
    truncate(
        &clean(&raw)
            .split('\n')
            .take(8)
            .collect::<Vec<_>>()
            .join("\n"),
        600,
    )
}
pub fn subject(tool: &str, input: &Value) -> Option<Value> {
    let tool = tool.trim().to_lowercase();
    let tool = tool.split("__").last().unwrap_or(&tool);
    if ![
        "probe_media",
        "sample_media_frames",
        "media_contact_sheet",
        "media_waveform",
        "transcribe_media",
        "generate_captions",
        "export_captions",
    ]
    .contains(&tool)
        || !input.is_object()
    {
        return None;
    }
    let id = |v: &Value| {
        v.as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 120
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            })
            .map(str::to_string)
    };
    let mut result = json!({});
    if tool == "generate_captions" {
        let ids = input["layerIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(id)
            .collect::<Vec<_>>();
        if let Some(first) = ids.first() {
            result["layerId"] = json!(first);
            result["clips"] = json!(ids.len().min(999));
        }
        return Some(result);
    }
    if let Some(v) = id(&input["layerId"]) {
        result["layerId"] = json!(v);
    }
    if tool == "export_captions" {
        result["format"] = json!(if input["format"] == "vtt" {
            "vtt"
        } else {
            "srt"
        });
        return Some(result);
    }
    if let Some(v) = id(&input["assetId"]) {
        result["assetId"] = json!(v);
    }
    if let Some(times) = input["times"].as_array().filter(|a| !a.is_empty()) {
        result["frames"] = json!(times.len().min(999));
    } else if let Some(count) = input["count"].as_f64().filter(|c| *c > 0.0) {
        result["frames"] = json!(count.trunc().min(999.0) as u64);
    }
    if input["auto"] == true {
        result["auto"] = json!(true);
    }
    for k in ["start", "end"] {
        if input[k].is_number() {
            result[k] = input[k].clone();
        }
    }
    if matches!(input["target"].as_str(), Some("source" | "composition")) {
        result["target"] = input["target"].clone();
    }
    Some(result)
}

#[cfg(test)]
mod effects_tests {
    use super::{effects, excerpt};
    use serde_json::json;

    /// Subagent 3: the Remembered row needed the whole reply, and the
    /// excerpt cuts any script that returns much (a watch's frames, a long
    /// value), so its row read as "Edited the composition". What it did is
    /// read before the cut, and a direct call says which note it changed.
    #[test]
    fn a_calls_memory_and_change_survive_the_excerpt() {
        let script =
            |output: &serde_json::Value| effects("mcp__powermove__run_script", &json!({}), output);
        let reply = json!({
            "calls": "project_memory, script.watch",
            "changed": false,
            "ok": true,
            "trace": [
                {"index": 0, "tool": "project_memory", "op": "project_memory.add", "ok": true,
                 "label": "Remember: Acme", "durationMs": 4, "argsShape": {"text": "Acme"},
                 "memory": {"operation": "add", "id": "n1", "text": "Acme"}},
                {"index": 1, "tool": "project_memory", "op": "project_memory.remove", "ok": false},
                {"index": 2, "tool": "script.watch", "op": "script.watch", "ok": true,
                 "label": "Watched IMG_6475.MOV 0:00–0:10 · 31 frames · with sound"}
            ],
            "value": "x".repeat(5_000)
        });
        let output = json!([{"type": "text", "text": reply.to_string()}]);
        assert!(serde_json::from_str::<serde_json::Value>(&excerpt(&output)).is_err());
        assert_eq!(
            script(&output),
            Some(json!({"ok": true, "changed": false, "count": 3,
            "memory": [{"operation": "add", "id": "n1", "text": "Acme"}],
            "trace": [
                {"ok": true, "label": "Remember: Acme", "op": "project_memory.add",
                 "tool": "project_memory", "durationMs": 4},
                {"ok": false, "op": "project_memory.remove", "tool": "project_memory"},
                {"ok": true, "label": "Watched IMG_6475.MOV 0:00–0:10 · 31 frames · with sound",
                 "op": "script.watch", "tool": "script.watch"}
            ]}))
        );
        // A long script keeps its first calls and says how many it made.
        let long = json!({"ok": true, "changed": true, "undo": "One Undo step: Agent · Grade.",
            "trace": (0..30).map(|i| json!({"op": "apply_commands(set_property)",
                "label": format!("Set opacity {i}"), "ok": true})).collect::<Vec<_>>()});
        let long = script(&json!(long.to_string())).unwrap();
        assert_eq!(long["trace"].as_array().unwrap().len(), 24);
        assert_eq!(
            (&long["count"], &long["changed"]),
            (&json!(30), &json!(true))
        );
        assert_eq!(long["undo"], "One Undo step: Agent · Grade.");
        // A direct call says which note it added, updated or removed, in
        // Aero's `project` tool too.
        let kept =
            json!({"ok": true, "entry": {"id": "n2", "kind": "fact", "text": "Bed"}, "total": 2});
        let kept = json!([{"type": "text", "text": kept.to_string()}]);
        let removed = json!(json!({"ok": true, "entry": null, "total": 1}).to_string());
        assert_eq!(
            effects(
                "mcp__powermove__project_memory",
                &json!({"operation": "update", "id": "n2", "text": "Bed"}),
                &kept
            ),
            Some(json!({"memory": [{"operation": "update", "id": "n2", "text": "Bed"}]}))
        );
        assert_eq!(
            effects(
                "project_memory",
                &json!({"operation": "remove", "id": "n2"}),
                &removed
            ),
            Some(json!({"memory": [{"operation": "remove", "id": "n2"}]}))
        );
        assert_eq!(
            effects(
                "project",
                &json!({"op": "memory", "args": {"operation": "add", "kind": "fact", "text": "Bed"}}),
                &kept
            ),
            Some(json!({"memory": [{"operation": "add", "id": "n2", "text": "Bed"}]}))
        );
        for (tool, input) in [
            ("project_memory", json!({"operation": "list"})),
            (
                "project",
                json!({"op": "layer", "args": {"operation": "add"}}),
            ),
            ("bash", json!({"operation": "add"})),
        ] {
            assert_eq!(effects(tool, &input, &kept), None, "{tool}");
        }
        // A script that failed says why and where, and still kept the note.
        let failed = json!({"ok": false, "changed": false, "error": "Line 2: boom", "trace": [
            {"op": "project_memory.add", "ok": true, "memory": {"operation": "add", "id": "n3", "text": "Cue"}},
            {"op": "edit_video", "ok": false}
        ], "failedCall": {"index": 1, "tool": "edit_video", "op": "edit_video", "label": "Cut",
            "argsShape": {"layerId": "l1"}, "error": "No such layer"}});
        let failed = script(&json!(format!("Error: {failed}"))).unwrap();
        assert_eq!(
            (&failed["ok"], &failed["error"]),
            (&json!(false), &json!("Line 2: boom"))
        );
        assert_eq!(
            failed["failedCall"],
            json!({"tool": "edit_video", "op": "edit_video", "label": "Cut",
                "argsShape": {"layerId": "l1"}, "error": "No such layer"})
        );
        assert_eq!(
            failed["memory"],
            json!([{"operation": "add", "id": "n3", "text": "Cue"}])
        );
        // Anything else says nothing.
        for other in [
            json!("ls -la\nproject.pmv"),
            json!(json!({"ok": true}).to_string()),
        ] {
            assert_eq!(script(&other), None, "{other}");
        }
        let refused = json!(json!({"ok": false, "error": "memory entry is missing"}).to_string());
        assert_eq!(
            effects(
                "project_memory",
                &json!({"operation": "remove", "id": "n9"}),
                &refused
            ),
            None
        );
    }
}
