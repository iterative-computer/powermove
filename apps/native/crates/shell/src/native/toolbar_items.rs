//! The toolbar v4 extension's declared items, read for both platforms: their
//! order, which stand in the middle, what they do and when they are on.
use super::shared::*;
use pm_design::is_protected_command;
use serde_json::Value;

pub(super) fn text<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item[key].as_str()
}

pub(super) fn native_id(item: &Value) -> &str {
    match text(item, "kind") {
        Some("space") => SPACE,
        Some("flexibleSpace") => FLEXIBLE,
        _ => text(item, "id").unwrap_or_default(),
    }
}

pub(super) fn custom(item: &Value) -> bool {
    !text(item, "kind")
        .unwrap_or_default()
        .starts_with("builtin:")
        && !matches!(native_id(item), SPACE | FLEXIBLE)
}

pub(super) fn order(declaration: Option<&[Value]>) -> Vec<String> {
    let Some(items) = declaration else {
        return TOOLBAR_ORDER.iter().map(|id| (*id).into()).collect();
    };
    let mut order: Vec<_> = items
        .iter()
        .filter(|item| item["visible"] != false && native_id(item) != "settings")
        .map(|item| native_id(item).to_owned())
        .collect();
    // Settings is native and cannot be removed, hidden, relabelled or moved.
    order.push("settings".into());
    order
}

pub(super) fn centered(
    declaration: Option<&[Value]>,
    hidden: &std::collections::HashSet<String>,
) -> Vec<String> {
    match declaration {
        None => {
            if hidden.contains("tools") {
                vec![]
            } else {
                vec!["tools".into()]
            }
        }
        Some(items) => items
            .iter()
            .filter(|item| {
                let id = native_id(item);
                id != "settings"
                    && !matches!(id, SPACE | FLEXIBLE)
                    && item["visible"] != false
                    && !hidden.contains(&id.to_ascii_lowercase())
                    && item["centered"]
                        .as_bool()
                        .unwrap_or(item["placement"] == "center")
            })
            .map(|item| native_id(item).to_owned())
            .collect(),
    }
}

pub(super) fn command(item: &Value) -> Option<Command> {
    let name = text(item, "command")?;
    if is_protected_command(name).is_some() {
        return None;
    }
    Some(Command {
        name: name.into(),
        args: item["args"].as_array().cloned().unwrap_or_default(),
        token: None,
    })
}

pub(super) fn enabled(desc: &Value, disabled: &std::collections::BTreeSet<String>) -> bool {
    desc["enabled"] != false && !text(desc, "enabledWhen").is_some_and(|cmd| disabled.contains(cmd))
}

pub(super) fn selected(desc: &Value, selected_tool: &str, menu: Option<&MenuState>) -> Option<bool> {
    text(desc, "selectedWhen")
        .map(|command| {
            command == selected_tool || menu.is_some_and(|menu| menu.checked.contains(command))
        })
        .or(desc["selected"].as_bool())
}

#[cfg(test)]
#[test]
fn toolbar_source_order_protects_settings_and_keeps_omissions_on_override() {
    use serde_json::json;
    let fork = json!([
        {"id":"export","kind":"builtin:export"},
        {"id":"snap","kind":"button","label":"Snap","command":"timeline.toggleSnapping"},
        {"id":"tools","kind":"builtin:tools"},
        {"id":"settings","kind":"builtin:settings","visible":false}
    ]);
    let base = order(fork.as_array().map(Vec::as_slice));
    assert_eq!(base, ["export", "snap", "tools", "settings"]);
    let override_order = vec!["add".into(), "tools".into(), "export".into()];
    assert_eq!(
        resolve_toolbar_order_from_base(&base, Some(&override_order), &[], &[], &base),
        ["tools", "export", "snap", "settings"]
    );
    assert_eq!(order(None), TOOLBAR_ORDER);
}

