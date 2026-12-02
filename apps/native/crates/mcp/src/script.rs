//! `run_script` (Settings › Experimental › Agent Scripts): an agent writes one
//! TypeScript script that calls many of the tools below, computes over their
//! results and returns a summary. Every call goes through the session's own
//! dispatch, so a script has exactly its run's access. The script's typed API
//! is generated from the catalog's schemas, so it can't drift from the tools.
use crate::catalog;
use serde_json::{Value, json};

pub const TOOL: &str = "run_script";
/// The profile setting that turns scripts on.
pub const SETTING: &str = "agentScripts";

/// What a script may call: reads, media analysis and edits that land in the
/// run's own session. Project switching, sessions, extensions, panels, threads,
/// the Store and exports stay direct tool calls.
/// Project memory stays a direct call: its notes are not part of Undo.
pub const SCRIPT_TOOLS: &[&str] = &[
    "get_project_state",
    "get_timeline",
    "list_media",
    "get_3d_scene",
    "check_project",
    "probe_media",
    "media_waveform",
    "transcribe_media",
    "select_layers",
    "apply_commands",
    "edit_layer_strips",
    "edit_video",
    "edit_3d",
    "generate_captions",
    "manage_media",
    "import_media_to_timeline",
];

pub fn script_tools() -> Vec<String> {
    SCRIPT_TOOLS.iter().map(|name| (*name).to_owned()).collect()
}

/// The tool's listing.
pub fn spec() -> Value {
    json!({
        "name": TOOL,
        "description": format!(
            "Run one TypeScript script that calls many Powermove tools and returns only a summary. Use it for many edits at once or for computing over data (transcripts, silences, layers, keyframes): e.g. read silences with media_waveform, compute the cuts, apply them with edit_video, and return \"removed 47 gaps\". For one simple edit, call the tool directly. \
    In the script, `await pm.<tool>(args)` calls a tool with the same arguments as a direct call and returns its result (an Error is thrown when it fails); `text(...)` logs a line; `return` a small value. Top-level await and return work. No network, files, timers or modules. transcribe_media and generate_captions answer within a few seconds in a script: call again while their status is transcribing or running. \
    Tools: {}. Pass types with tool names (and no script) to get their TypeScript declarations. \
    Limits: {}s, 64 KB of source, 128 MB of heap and 64 MB of buffers, 2000 tool calls, 16 KB of output. The script's project changes become one Undo step (the result's undo says when they could not), and a session's edits join into one step when it finishes. On an error, the result says which calls completed; changes made before it stay applied.",
            SCRIPT_TOOLS.join(", "),
            DEFAULT_SECONDS
        ),
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "script": {"type": "string", "minLength": 1, "maxLength": 65536, "description": "TypeScript: the body of an async function."},
                "types": {"type": "array", "items": {"type": "string", "enum": SCRIPT_TOOLS}, "uniqueItems": true, "description": "Tool names whose declarations to return instead of running a script."},
                "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": MAX_SECONDS, "description": format!("Wall time limit; default {DEFAULT_SECONDS}.")},
                "label": {"type": "string", "maxLength": 80, "description": "The Undo step's name."}
            }
        }
    })
}
pub const DEFAULT_SECONDS: u64 = 120;
pub const MAX_SECONDS: u64 = 600;

/// `declare const pm: { … }` for `names`, from the tools' input schemas.
pub fn declarations(names: &[String]) -> String {
    let mut out = String::from("declare const pm: {\n");
    for name in names {
        let Some(spec) = catalog::spec(name) else {
            continue;
        };
        if let Some(description) = spec["description"].as_str() {
            let first = description.split(". ").next().unwrap_or(description);
            out.push_str(&format!(
                "  /** {} */\n",
                first.trim_end_matches('.').replace("*/", "*\\/")
            ));
        }
        out.push_str(&format!(
            "  {name}(args: {}): Promise<any>;\n",
            ts_type(&spec["inputSchema"], 1)
        ));
    }
    out.push_str("};\ndeclare function text(...values: unknown[]): void;\n");
    out
}

/// A JSON schema as a TypeScript type.
pub fn ts_type(schema: &Value, depth: usize) -> String {
    if depth > 8 {
        return "any".into();
    }
    if let Some(values) = schema["enum"].as_array() {
        return values
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
    }
    if let Some(constant) = schema.get("const") {
        return constant.to_string();
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(variants) = schema[key].as_array() {
            return variants
                .iter()
                .map(|variant| ts_type(variant, depth + 1))
                .collect::<Vec<_>>()
                .join(" | ");
        }
    }
    let one = |kind: &str| -> String {
        match kind {
            "string" => "string".into(),
            "number" | "integer" => "number".into(),
            "boolean" => "boolean".into(),
            "null" => "null".into(),
            "array" => {
                let item = schema
                    .get("items")
                    .map_or("any".into(), |items| ts_type(items, depth + 1));
                if item.contains(' ') {
                    format!("({item})[]")
                } else {
                    format!("{item}[]")
                }
            }
            "object" => object(schema, depth),
            _ => "any".into(),
        }
    };
    match &schema["type"] {
        Value::String(kind) => one(kind),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .map(one)
            .collect::<Vec<_>>()
            .join(" | "),
        _ if schema["properties"].is_object() => object(schema, depth),
        _ => "any".into(),
    }
}
fn object(schema: &Value, depth: usize) -> String {
    let Some(properties) = schema["properties"].as_object().filter(|p| !p.is_empty()) else {
        return "Record<string, any>".into();
    };
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let indent = "  ".repeat(depth + 1);
    let mut fields: Vec<String> = properties
        .iter()
        .map(|(key, value)| {
            let optional = if required.contains(&key.as_str()) {
                ""
            } else {
                "?"
            };
            let key = if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                key.clone()
            } else {
                Value::String(key.clone()).to_string()
            };
            format!("{indent}{key}{optional}: {};", ts_type(value, depth + 1))
        })
        .collect();
    if schema["additionalProperties"] != false {
        fields.push(format!("{indent}[key: string]: any;"));
    }
    format!("{{\n{}\n{}}}", fields.join("\n"), "  ".repeat(depth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_script_tool_is_a_catalog_tool_and_declared_from_its_schema() {
        let all = script_tools();
        for name in &all {
            assert!(catalog::spec(name).is_some(), "{name}");
        }
        let declared = declarations(&all);
        for name in &all {
            assert!(declared.contains(&format!("  {name}(args: ")), "{name}");
        }
        // The declaration is the schema: every property of every tool, its
        // enum values and whether it is required.
        for name in &all {
            let schema = &catalog::spec(name).unwrap()["inputSchema"];
            for (key, property) in schema["properties"].as_object().into_iter().flatten() {
                assert!(
                    declared.contains(&format!("{key}?: "))
                        || declared.contains(&format!("{key}: ")),
                    "{name}.{key}"
                );
                for value in property["enum"].as_array().into_iter().flatten() {
                    assert!(
                        declared.contains(&value.to_string()),
                        "{name}.{key} {value}"
                    );
                }
            }
        }
        let video = declarations(&["edit_video".into()]);
        assert!(
            video.contains(r#"operation: "insert" | "split" | "trim""#),
            "{video}"
        );
        assert!(video.contains("layerId?: string;"));
        assert!(
            !video.contains("[key: string]"),
            "additionalProperties false"
        );
    }

    #[test]
    fn the_listing_names_every_script_tool_and_validates() {
        let spec = spec();
        let description = spec["description"].as_str().unwrap();
        for name in SCRIPT_TOOLS {
            assert!(description.contains(name), "{name}");
        }
        assert!(!description.contains("REPL"));
        assert!(!SCRIPT_TOOLS.contains(&TOOL));
        for lifecycle in [
            "start_session",
            "finish_session",
            "rollback_changes",
            "publish_extensions",
            "run_command",
            "interact_panel",
        ] {
            assert!(!SCRIPT_TOOLS.contains(&lifecycle), "{lifecycle}");
        }
    }
}
