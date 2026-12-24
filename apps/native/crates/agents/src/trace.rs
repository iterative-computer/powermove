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
/// error and failing call. Only Powermove scripts supply these fields.
pub fn effects(tool: &str, _input: &Value, output: &Value) -> Option<Value> {
    // Claude Code and compatible clients name Powermove's tools
    // mcp__powermove__…, exactly, Codex by the tool's own name; Aero's are
    // its own. Another server's goes by its server's name, whatever its case.
    let tool = tool.trim();
    let lower = match tool.strip_prefix("mcp__powermove__") {
        Some(short) => short.to_lowercase(),
        None if tool.to_lowercase().starts_with("mcp__") => return None,
        None => tool.to_lowercase(),
    };
    let short = lower.as_str();
    if !matches!(short, "run_script" | "script") {
        return None;
    }
    let reply = reply_of(output)?;
    // A script that didn't type-check has declarations too, beside its trace.
    if reply["declarations"].is_string() && reply["trace"].is_null() {
        return Some(
            json!({"ok": true, "changed": false, "trace": [],
            "count": 0, "lookup": true}),
        );
    }
    if let Some(calls) = reply["trace"].as_array() {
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
                for key in ["durationMs", "times"] {
                    if call[key].is_number() {
                        step[key] = call[key].clone();
                    }
                }
                step
            })
            .collect();
        // Runs of the same step come as one row with its `times`.
        let count: u64 = calls.iter().map(|call| call["times"].as_u64().unwrap_or(1)).sum();
        let mut done = json!({"ok": reply["ok"] == true, "changed": reply["changed"] == true,
            "trace": steps, "count": count});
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
    None
}
/// A tool's reply as an object. A script that watched answers in several
/// blocks (its reply, then what it saw: a line per frame, the frames, the
/// sound), so the reply is the first block that is one; else the whole
/// output, or what follows its first `{` ("Error: {…}"). Codex can hand the
/// result back wrapped as text in a result of its own, more than once, so a
/// reply that is only such a wrapper is opened.
fn reply_of(output: &Value) -> Option<Value> {
    let mut reply = block_reply(output)?;
    for _ in 0..3 {
        let wrapper = reply.get("content").is_some_and(Value::is_array)
            && ["ok", "trace", "declarations", "entry"]
                .iter()
                .all(|key| reply.get(key).is_none());
        match wrapper.then(|| block_reply(&reply)).flatten() {
            Some(inner) => reply = inner,
            None => break,
        }
    }
    Some(reply)
}
fn block_reply(output: &Value) -> Option<Value> {
    let parse = |text: &str| {
        let text = text.trim();
        serde_json::from_str::<Value>(text)
            .ok()
            .or_else(|| serde_json::from_str::<Value>(&text[text.find('{')?..]).ok())
            .filter(Value::is_object)
    };
    let blocks = match output {
        Value::Array(blocks) => Some(blocks),
        Value::Object(reply) => reply.get("content").and_then(Value::as_array),
        _ => None,
    };
    blocks
        .into_iter()
        .flatten()
        .find_map(|block| parse(&output_text(block)))
        .or_else(|| parse(&output_text(output)))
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
/// Label a running watch before the script returns its trace.
pub fn script_intent(tool: &str, input: &Value) -> Option<&'static str> {
    let tool = tool.trim();
    let short = match tool.strip_prefix("mcp__powermove__") {
        Some(short) => short.to_lowercase(),
        None if tool.to_lowercase().starts_with("mcp__") => return None,
        None => tool.to_lowercase(),
    };
    let script = match short.as_str() {
        "run_script" => input["script"].as_str()?,
        "script" => input["script"]
            .as_str()
            .or(input["args"]["script"].as_str())?,
        _ => return None,
    };
    script.contains("pm.watch(").then_some("watch")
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
    use super::{effects, excerpt, script_intent};
    use serde_json::json;

    /// Design review: a watch still running read "Editing the composition".
    #[test]
    fn a_running_script_says_whether_it_watches() {
        let script = |s: &str| json!({ "script": s });
        let watch = script("const seen = await pm.watch({ clip: 'c1' }); return seen;");
        let note = script("await pm.project.remember({ kind: 'fact', text: 'Acme' });");
        let edit = script(
            "await pm.project.remember({ kind: 'fact', text: 'Acme' }); await pm.timeline.trim('c1', 1);",
        );
        for own in ["run_script", "mcp__powermove__run_script"] {
            assert_eq!(script_intent(own, &watch), Some("watch"), "{own}");
            assert_eq!(script_intent(own, &note), None, "{own}");
            assert_eq!(script_intent(own, &edit), None, "{own}");
        }
        let aero =
            json!({"op": "run", "args": {"script": "return await pm.watch({ clip: 'c1' });"}});
        assert_eq!(script_intent("script", &aero), Some("watch"));
        assert_eq!(script_intent("mcp__other__run_script", &watch), None);
        assert_eq!(script_intent("run_script", &script("return 1;")), None);
        assert_eq!(
            script_intent("run_script", &script("npm.project.remember(1)")),
            None
        );
    }

    /// Subagent 3, round four: a server named Powermove's name in another
    /// case passed for Powermove's own, its script's notes read as kept.
    #[test]
    fn a_server_named_powermove_in_another_case_is_another_server() {
        let reply = json!({"ok": true, "changed": false, "trace": [
            {"tool": "project_memory", "ok": true,
             "memory": {"operation": "add", "id": "n1", "text": "Acme"}}]});
        let output = json!([{"type": "text", "text": reply.to_string()}]);
        for own in ["mcp__powermove__run_script", "run_script", " script "] {
            assert!(effects(own, &json!({}), &output).is_some(), "{own}");
        }
        for foreign in [
            "mcp__PowerMove__run_script",
            "mcp__POWERMOVE__run_script",
            "MCP__powermove__run_script",
            "mcp__other__run_script",
            "mcp__powermove__aux__run_script",
            "mcp__powermove__aux__project_memory",
        ] {
            assert_eq!(effects(foreign, &json!({}), &output), None, "{foreign}");
        }
    }
    /// PMV-7's Astra turn: real Codex handed a watch's reply back wrapped as
    /// text twice over, and a types lookup answers with declarations only,
    /// so a turn that changed nothing read "Edited the composition".
    #[test]
    fn a_reply_codex_wraps_and_a_types_lookup_still_say_they_changed_nothing() {
        let reply = json!({"calls": "get_timeline, script.watch", "changed": false, "ok": true,
            "trace": [{"op": "get_timeline", "tool": "get_timeline", "ok": true},
                      {"op": "script.watch", "tool": "script.watch", "ok": true}]});
        let wrap =
            |inner: String| json!({"content": [{"type": "text", "text": inner}]}).to_string();
        let output = json!({"content": [{"type": "text", "text": wrap(wrap(reply.to_string()))}],
            "isError": false});
        let done = effects("run_script", &json!({}), &output).expect("the reply is read");
        assert_eq!(done["changed"], false);
        assert_eq!(done["trace"][1]["op"], "script.watch");

        let lookup = json!([{"type": "text", "text": json!({"declarations": "pm.watch(of…)", "missing": []}).to_string()}]);
        let done = effects("run_script", &json!({}), &lookup).expect("a lookup is read");
        assert_eq!(done["changed"], false);
        assert_eq!(done["lookup"], true);
        assert_eq!(done["trace"], json!([]));
        assert_eq!(effects("mcp__other__run_script", &json!({}), &lookup), None);
    }
    /// A script that didn't type-check answers with the declarations it needs:
    /// that is a failure to show, not a lookup.
    #[test]
    fn a_type_error_with_declarations_is_still_a_failure() {
        let reply = json!({"ok": false, "error": "The script did not type-check:\nLine 1:1: x",
            "calls": "none", "trace": [], "changed": false, "declarations": "pm.text.set(…)"});
        let output = json!([{"type": "text", "text": reply.to_string()}]);
        let done = effects("run_script", &json!({}), &output).expect("the reply is read");
        assert_eq!(done["ok"], false);
        assert!(done["lookup"].is_null());
        assert!(done["error"].as_str().unwrap().contains("did not type-check"));
    }
    #[test]
    fn a_scripts_changes_survive_the_excerpt_but_legacy_notes_are_ignored() {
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
        // A failed script still identifies the failing call.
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
        assert!(failed.get("memory").is_none());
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

    /// Found live: a script that watched answers in several blocks (its
    /// reply, a line per frame, the frames, the sound), and the reply read
    /// as all of them joined, which isn't JSON, so the row said "Edited
    /// the composition" for a watch.
    #[test]
    fn a_watchs_reply_is_its_own_block_among_what_it_saw() {
        let reply = json!({"calls": "script.watch", "changed": false, "ok": true, "trace": [
            {"index": 1, "op": "script.watch", "tool": "script.watch", "ok": true,
             "label": "Watched Main 0:00–0:03 · 9 frames · with sound"}]});
        let blocks = json!([
            {"type": "text", "text": reply.to_string()},
            {"type": "text", "text": "Watched Main 0:00–0:03 · 9 frames · with sound\nSound: speech none · music 0:00.80–0:03.00 {loud}"},
            {"type": "text", "text": "Frame at 0 s"},
            {"type": "image", "data": "AAAA", "mimeType": "image/jpeg"},
            {"type": "audio", "data": "AAAA", "mimeType": "audio/wav"}
        ]);
        // Codex hands the MCP result whole, Claude Code its content.
        for output in [json!({"content": blocks.clone(), "isError": false}), blocks] {
            let done = effects("run_script", &json!({}), &output).unwrap();
            assert_eq!(
                done["trace"][0]["label"],
                "Watched Main 0:00–0:03 · 9 frames · with sound"
            );
            assert_eq!(
                (&done["ok"], &done["changed"]),
                (&json!(true), &json!(false))
            );
        }
    }

    #[test]
    fn only_powermoves_own_tools_say_what_they_did() {
        let printed = json!({"ok": true, "trace": [{"ok": true,
            "memory": {"operation": "add", "id": "n1", "text": "Fake"}}]})
        .to_string();
        for tool in [
            "bash",
            "Bash",
            "shell",
            "mcp__other__run_script",
            "mcp__elsewhere__script",
        ] {
            assert_eq!(effects(tool, &json!({}), &json!(printed)), None, "{tool}");
        }
        let kept = json!(json!({"ok": true, "entry": {"id": "n2", "text": "Bed"}}).to_string());
        assert_eq!(
            effects(
                "mcp__other__project_memory",
                &json!({"operation": "add"}),
                &kept
            ),
            None
        );
        // Codex names a tool by itself, Aero's script tool is its own.
        for tool in ["run_script", "script", "mcp__powermove__run_script"] {
            let effects = effects(tool, &json!({}), &json!(printed)).unwrap();
            assert!(effects.get("memory").is_none());
            assert!(effects["trace"].is_array());
        }
    }
}
