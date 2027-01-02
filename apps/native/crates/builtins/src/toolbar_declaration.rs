//! Validation at the generation-owned host boundary. Only the toolbar realm
//! (including its replacement) can replace the window's native declaration.
use serde_json::Value;

const BUILTINS: &[&str] = &[
    "title",
    "tools",
    "add",
    "tasks",
    "sync",
    "agent",
    "export",
    "panelLibrary",
    "settings",
];

fn text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
}

fn action(item: &Value, requires_command: bool) -> bool {
    item.is_object()
        && text(&item["id"])
        && item["id"].as_str().is_some_and(|id| {
            id.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        && ["label", "icon", "tooltip", "enabledWhen", "selectedWhen"]
            .into_iter()
            .all(|key| item.get(key).is_none_or(text))
        && ["enabled", "selected"]
            .into_iter()
            .all(|key| item.get(key).is_none_or(Value::is_boolean))
        && item
            .get("args")
            .is_none_or(|v| v.as_array().is_some_and(|a| a.len() <= 32))
        && match item.get("command") {
            Some(command) => {
                text(command)
                    && pm_design::is_protected_command(command.as_str().unwrap()).is_none()
            }
            None => !requires_command,
        }
}

pub(crate) fn validate(input: &Value) -> Result<Vec<Value>, &'static str> {
    let list = input
        .as_array()
        .filter(|items| items.len() <= 64)
        .ok_or("toolbar declaration must be an array of at most 64 items")?;
    let mut ids = std::collections::BTreeSet::new();
    for item in list {
        let kind = item["kind"].as_str().ok_or("toolbar item needs a kind")?;
        let id = item["id"].as_str().ok_or("toolbar item needs an id")?;
        if !action(item, matches!(kind, "button" | "toggle"))
            || !ids.insert(id)
            || item.get("visible").is_some_and(|v| !v.is_boolean())
            || item.get("centered").is_some_and(|v| !v.is_boolean())
            || item
                .get("placement")
                .is_some_and(|v| !matches!(v.as_str(), Some("leading" | "center" | "trailing")))
        {
            return Err("invalid/duplicate toolbar item");
        }
        if let Some(material) = item.get("material")
            && (id == "settings" || matches!(kind, "space" | "flexibleSpace")
                || serde_json::from_value::<pm_design::ControlMaterial>(material.clone()).is_err())
        {
            return Err("invalid toolbar material or protected item");
        }
        if let Some(builtin) = kind.strip_prefix("builtin:") {
            if builtin != id || !BUILTINS.contains(&builtin) || item.get("command").is_some() {
                return Err("unknown native toolbar item or changed native identity/command");
            }
            continue;
        }
        if BUILTINS
            .iter()
            .any(|builtin| builtin.eq_ignore_ascii_case(id))
            || [
                "home",
                "agentPresence",
                "extToolbar",
                "extToolbarLeading",
                "extToolbarCenter",
                "extToolbarTrailing",
            ]
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(id))
            || id.to_ascii_lowercase().starts_with("nstoolbar")
            || pm_design::is_protected_ui_target(&format!("toolbar.{id}")).is_some()
        {
            return Err("reserved native toolbar id");
        }
        match kind {
            "space" | "flexibleSpace" => {}
            "label" | "button" | "toggle" if text(&item["label"]) => {}
            "menu" | "segmented" | "group" if text(&item["label"]) => {
                let children = item["items"]
                    .as_array()
                    .filter(|items| !items.is_empty() && items.len() <= 32)
                    .ok_or("toolbar group/menu needs 1–32 items")?;
                let mut child_ids = std::collections::BTreeSet::new();
                if !children.iter().all(|child| {
                    action(child, true)
                        && text(&child["label"])
                        && child_ids.insert(child["id"].as_str().unwrap())
                }) {
                    return Err("invalid or duplicate toolbar group/menu action");
                }
            }
            _ => return Err("unknown toolbar kind or missing label"),
        }
    }
    Ok(list.clone())
}

#[cfg(test)]
#[test]
fn toolbar_source_validation_accepts_native_and_rejects_invalid_or_protected_items() {
    use serde_json::json;
    assert!(validate(&json!([])).is_ok()); // Native Settings is injected by the shell.
    assert!(validate(&json!([
        {"id":"title","kind":"builtin:title","material":"liquidGlass"},
        {"id":"snap","kind":"toggle","label":"Snap","command":"timeline.toggleSnapping","selectedWhen":"timeline.toggleSnapping"},
        {"id":"actions","kind":"menu","label":"Actions","items":[{"id":"pen","label":"Pen","command":"toolPen","args":[1]}]}
    ])).is_ok());
    for invalid in [
        json!([{"id":"a","kind":"bogus"}]),
        json!([{"id":"tools","kind":"builtin:tools","material":"bogus"}]),
        json!([{"id":"settings","kind":"builtin:settings","material":"flat"}]),
        json!([{"id":"a","kind":"button","label":"Bad"}]),
        json!([{"id":"a","kind":"button","label":"Bad","command":"settings"}]),
        json!([{"id":"Settings","kind":"label","label":"Fake"}]),
        json!([{"id":"toolbar.settings","kind":"label","label":"Fake"}]),
        json!([{"id":"tasks","kind":"builtin:tools"}]),
        json!([{"id":"a","kind":"space"},{"id":"a","kind":"space"}]),
        json!([{"id":"a","kind":"space","visible":"false"}]),
        json!([{"id":"a","kind":"menu","label":"Empty","items":[]}]),
    ] {
        assert!(validate(&invalid).is_err(), "accepted {invalid}");
    }
}
