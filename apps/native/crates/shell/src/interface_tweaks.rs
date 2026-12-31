//! Personal changes to stock Powermove. Resolve at display time so a tweak
//! never becomes an interface card or leaks into a saved interface version.
use pm_design::UiComponentMount;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::OnceLock};

const STOCK: [(&str, &str, &str); 4] = [
    ("timeline", "Compact timeline", "Timeline"),
    ("leftRail", "Vertical toolbar", "Left rail"),
    ("rightRail", "Quick Edits", "Right rail"),
    ("headers", "Minimal panel headers", "Panel headers"),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Change {
    name: Option<String>,
    enabled: bool,
    deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mount: Option<UiComponentMount>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Preferences {
    changes: BTreeMap<String, Change>,
    #[serde(default)]
    pub close_panels: bool,
}

impl Preferences {
    pub(crate) fn load(session: Option<&Path>) -> Self {
        session
            .and_then(|p| std::fs::read(p.with_file_name("interface-tweaks.json")).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, session: Option<&Path>) -> Result<(), String> {
        for item in self.changes.values() {
            if let Some(mount) = &item.mount {
                mount.component.validate()?;
                crate::control_plane::check_interface_commands(&json!(mount))?;
            }
        }
        if let Some(p) = session {
            let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
            crate::interface_mod::write_atomic(&p.with_file_name("interface-tweaks.json"), &bytes)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn items(&self) -> Value {
        Value::Array(
            STOCK
                .iter()
                .filter_map(|&(id, title, subtitle)| {
                    let change = self.changes.get(id);
                    if change.is_some_and(|c| c.deleted) {
                        return None;
                    }
                    let name = change.and_then(|c| c.name.as_deref()).unwrap_or(title);
                    Some(
                        json!({"id":id,"name":name,"subtitle":subtitle,"enabled":self.enabled(id)}),
                    )
                })
                .chain(self.changes.iter().filter_map(|(id, item)| {
                    let mount = item.mount.as_ref()?;
                    let subtitle = match mount.target.as_str() {
                        "chrome.leftRail" => "Left rail",
                        "chrome.rightRail" => "Right rail",
                        "chrome.topBar" => "Top bar",
                        "chrome.bottomBar" => "Bottom bar",
                        _ => return None,
                    };
                    Some(json!({"id":id,"name":item.name,"subtitle":subtitle,"enabled":item.enabled,"custom":true}))
                }))
                .collect(),
        )
    }

    pub(crate) fn edit(&mut self, op: &str, id: &str, value: &Value) -> Result<(), String> {
        if op == "tweak.reset" {
            self.changes.retain(|_, item| {
                item.enabled = false;
                item.mount.is_some()
            });
            return Ok(());
        }
        if op == "tweak.keep" {
            self.close_panels = !value.as_bool().ok_or("Expected a switch value")?;
            return Ok(());
        }
        if op == "tweak.mount" {
            crate::control_plane::check_interface_commands(value)?;
            let target = value["target"].as_str().unwrap_or_default();
            if !matches!(
                target,
                "chrome.leftRail" | "chrome.rightRail" | "chrome.topBar" | "chrome.bottomBar"
            ) {
                return Err("Choose a stock rail or bar".into());
            }
            let mut controls = pm_design::ControlStyleRegistry::default();
            let component =
                serde_json::from_value(value["spec"].clone()).map_err(|e| e.to_string())?;
            controls.mount(target, pm_design::UiMountMode::Replace, component)?;
            let mount = controls.components.remove(target).unwrap();
            let key = format!("custom.{}", mount.component.id);
            self.changes.insert(
                key.clone(),
                Change {
                    mount: Some(mount),
                    ..Default::default()
                },
            );
            self.edit("tweak.rename", &key, &value["name"])?;
            return self.edit("tweak.toggle", &key, &Value::Bool(true));
        }
        let custom = self.changes.get(id).is_some_and(|c| c.mount.is_some());
        if (!custom && !STOCK.iter().any(|t| t.0 == id))
            || self.changes.get(id).is_some_and(|c| c.deleted)
        {
            return Err("Unknown interface tweak".into());
        }
        if custom && op == "tweak.delete" {
            self.changes.remove(id);
            return Ok(());
        }
        // One rail can hold only one replacement. Keep the other choices available.
        if op == "tweak.toggle" && value == true {
            let target = self
                .changes
                .get(id)
                .and_then(|item| item.mount.as_ref())
                .map(|m| m.target.clone())
                .unwrap_or_else(|| format!("chrome.{id}"));
            for (key, item) in &mut self.changes {
                if target.strip_prefix("chrome.") == Some(key.as_str())
                    || item.mount.as_ref().is_some_and(|m| m.target == target)
                {
                    item.enabled = false;
                }
            }
        }
        let item = self.changes.entry(id.into()).or_default();
        match op {
            "tweak.toggle" => item.enabled = value.as_bool().ok_or("Expected a switch value")?,
            "tweak.rename" => {
                let name = value.as_str().unwrap_or_default().trim();
                if name.is_empty()
                    || name.chars().count() > 80
                    || name.chars().any(char::is_control)
                {
                    return Err("Choose a name of 1–80 characters".into());
                }
                item.name = Some(name.into());
            }
            "tweak.delete" => {
                *item = Change {
                    deleted: true,
                    ..Default::default()
                }
            }
            _ => return Err("Unknown tweak action".into()),
        }
        Ok(())
    }

    pub(crate) fn enabled(&self, id: &str) -> bool {
        self.changes
            .get(id)
            .is_some_and(|c| c.enabled && !c.deleted)
    }

    pub(crate) fn rail(&self, target: &str) -> Option<&UiComponentMount> {
        if let Some(mount) = self
            .changes
            .values()
            .filter(|item| item.enabled)
            .filter_map(|item| item.mount.as_ref())
            .find(|m| m.target == target)
        {
            return Some(mount);
        }
        static RAILS: OnceLock<[UiComponentMount; 2]> = OnceLock::new();
        if !self.enabled(target.strip_prefix("chrome.")?) {
            return None;
        }
        RAILS.get_or_init(rails).iter().find(|r| r.target == target)
    }
}

fn tool_rail(
    target: &str,
    id: &str,
    label: &str,
    tools: &[(&str, &str, &str)],
) -> UiComponentMount {
    let prefix = id.strip_suffix(".tools").unwrap_or(id);
    let children: Vec<_> = tools
        .iter()
        .map(|(command, title, icon)| {
            json!({
                "id": format!("{prefix}.{command}"), "kind": "iconButton",
                "accessibilityLabel": title, "tooltip": title, "icon": icon, "command": command,
            })
        })
        .collect();
    serde_json::from_value(json!({"target": target, "mode": "replace", "component": {
        "id": id, "kind": "column", "accessibilityLabel": label, "children": children
    }}))
    .expect("valid built-in rail")
}

/// Offered on stock Powermove without changing anyone's existing editor.
fn rails() -> [UiComponentMount; 2] {
    let rail = tool_rail(
        "chrome.leftRail",
        "vertical.tools",
        "Vertical toolbar",
        &[
            ("toolSelect", "Select", "cursorarrow"),
            ("toolAnchor", "Anchor", "scope"),
            ("toolShape", "Shape", "square"),
            ("toolPen", "Pen", "pencil.tip"),
            ("toolText", "Text", "textformat"),
            ("toolHand", "Hand", "hand.raised"),
            ("toolZoom", "Zoom", "magnifyingglass"),
            ("toolRotate", "Rotate", "rotate.right"),
        ],
    );
    let quick_edits = tool_rail(
        "chrome.rightRail",
        "quickEdits",
        "Quick Edits",
        &[
            ("duplicate", "Duplicate selection", "plus.square.on.square"),
            ("split", "Split at playhead", "scissors"),
            ("precompose", "Precompose selection", "square.stack.3d.up"),
            (
                "bringForward",
                "Bring forward",
                "square.2.layers.3d.top.filled",
            ),
            (
                "sendBackward",
                "Send backward",
                "square.2.layers.3d.bottom.filled",
            ),
        ],
    );
    [rail, quick_edits]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authored_rail_is_independent_of_stock_and_removable() {
        let mut prefs = Preferences::default();
        prefs
            .edit("tweak.toggle", "rightRail", &json!(true))
            .unwrap();
        let args = json!({"target":"chrome.rightRail","name":"My tools",
            "spec":{"id":"mine","kind":"button","label":"Duplicate","command":"duplicate"}});
        let mut blocked = args.clone();
        blocked["spec"]["command"] = json!("workspace.applyPreset");
        assert!(prefs.edit("tweak.mount", "", &blocked).is_err());
        prefs.edit("tweak.mount", "", &args).unwrap();
        assert!(!prefs.enabled("rightRail"));
        assert_eq!(prefs.rail("chrome.rightRail").unwrap().component.id, "mine");
        prefs
            .edit("tweak.toggle", "rightRail", &json!(true))
            .unwrap();
        assert!(!prefs.enabled("custom.mine"));
        prefs
            .edit("tweak.delete", "custom.mine", &Value::Null)
            .unwrap();
        assert_eq!(prefs.items().as_array().unwrap().len(), 4);
        assert!(
            prefs
                .edit("tweak.mount", "", &json!({"target":"settings"}))
                .is_err()
        );
    }

    #[test]
    fn deletion_survives_restart_and_reset_restores_the_stock_list() {
        let tmp = std::env::temp_dir().join(format!("pm-tweaks-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let session = tmp.join("session.json");
        let mut prefs = Preferences::default();
        prefs
            .edit("tweak.toggle", "rightRail", &json!(true))
            .unwrap();
        prefs
            .edit("tweak.toggle", "leftRail", &json!(true))
            .unwrap();
        let rail = prefs.rail("chrome.rightRail").unwrap();
        assert_eq!(
            rail.component
                .children
                .iter()
                .filter_map(|item| item.command.as_deref())
                .collect::<Vec<_>>(),
            [
                "duplicate",
                "split",
                "precompose",
                "bringForward",
                "sendBackward"
            ]
        );
        prefs
            .edit("tweak.delete", "rightRail", &Value::Null)
            .unwrap();
        prefs.save(Some(&session)).unwrap();
        let mut prefs = Preferences::load(Some(&session));
        assert!(prefs.rail("chrome.rightRail").is_none());
        assert!(prefs.rail("chrome.leftRail").is_some());
        assert_eq!(prefs.items().as_array().unwrap().len(), 3);
        assert!(
            prefs
                .edit("tweak.toggle", "rightRail", &json!(true))
                .is_err()
        );
        prefs.edit("tweak.reset", "", &Value::Null).unwrap();
        assert_eq!(prefs.items(), Preferences::default().items());
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
