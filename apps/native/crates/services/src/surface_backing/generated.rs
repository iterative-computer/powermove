//! S102. Tag: core/generated-bindings.ts and GeneratedPanel.svelte.
//! This module validates generated-panel edits and classifies button effects.
use super::{invalid, unavailable};
use crate::Result;
use serde_json::{Value, json};

/// Existing out-of-range values remain inspectable. Only an edit clamps to the
/// declared numeric range (S102); unknown control metadata is left untouched.
pub fn edit_value(control: &Value, value: Value) -> Result<Value> {
    if !matches!(control["type"].as_str(), Some("slider" | "number")) {
        return Ok(value);
    }
    let mut value = value
        .as_f64()
        .ok_or_else(|| invalid("invalid generated number"))?;
    let min = control["min"].as_f64();
    let max = control["max"].as_f64();
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return Err(invalid("invalid generated numeric range"));
    }
    if let Some(min) = min {
        value = value.max(min);
    }
    if let Some(max) = max {
        value = value.min(max);
    }
    Ok(json!(value))
}

pub fn strip_manifest_commands(commands: &Value) -> Result<Vec<Value>> {
    let commands = commands
        .as_array()
        .ok_or_else(|| invalid("commands must be an array"))?;
    commands
        .iter()
        .map(|command| {
            let mut clean = command
                .as_object()
                .cloned()
                .ok_or_else(|| invalid("command must be an object"))?;
            for key in ["overrideLock", "preserveHandEdits", "markIntent"] {
                clean.remove(key);
            }
            Ok(Value::Object(clean))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub enum ButtonEffect {
    Tool {
        action: Value,
        state: Value,
        apply: bool,
    },
    Undo,
    Reset,
    Commands(Vec<Value>),
    Command(String),
    AgentPrompt(Value),
    None,
}

pub fn button_effect(control: &Value, state: &Value) -> Result<ButtonEffect> {
    let action = &control["action"];
    match action["type"].as_str() {
        Some("transform" | "easing" | "script") => {
            let apply = match action["mode"].as_str() {
                Some("apply") => true,
                Some("preview") => false,
                _ => return Err(invalid("invalid tool mode")),
            };
            Ok(ButtonEffect::Tool {
                action: action.clone(),
                state: state.clone(),
                apply,
            })
        }
        Some("history") if action["command"] == "undo" => Ok(ButtonEffect::Undo),
        Some("reset") => Ok(ButtonEffect::Reset),
        Some(_) => Err(unavailable("unrecognized generated action retained")),
        None => {
            if let Some(commands) = control.get("commands") {
                return strip_manifest_commands(commands).map(ButtonEffect::Commands);
            }
            if let Some(cmd) = control["cmd"].as_str().filter(|s| !s.is_empty()) {
                return Ok(ButtonEffect::Command(cmd.into()));
            }
            if let Some(prompt) = control.get("prompt").filter(|v| !v.is_null()) {
                return Ok(ButtonEffect::AgentPrompt(prompt.clone()));
            }
            Ok(ButtonEffect::None)
        }
    }
}
