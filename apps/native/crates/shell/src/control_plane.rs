//! Full programmatic UI control plane for Powermove's shell, layout,
//! workspaces, panel headers, toolbar, status bar, theme overrides, and keymap.
//! Every mutation is validated and transactional via [`UiSnapshot`].
use crate::{
    keymap::{self, Clash, Keymap},
    layout::{Dock, DropTarget, Group, Layout, PANELS, Panels, VIEWER},
    menu::{TOOLS, tool_index},
    theme, workspace,
};
use pm_design::{
    Accessibility, ControlInventory, ControlStyle, ControlStyleRegistry, Scheme, ThemeOverride,
    TokenSchemaEntry, Tokens, UiComponentSpec, UiMountMode, is_protected_command,
    is_protected_ui_target, presets,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn default_true() -> bool {
    true
}

/// Programmatic override for a panel's tab/header title, icon, badge, or visibility.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelHeaderOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

/// Valid `ToolbarOverride::style` values mapped to `NSWindowToolbarStyle`.
pub const VALID_TOOLBAR_STYLES: &[&str] = &[
    "unified",
    "unifiedCompact",
    "expanded",
    "preference",
    "automatic",
];

/// Valid `ToolbarOverride::display_mode` values mapped to `NSToolbarDisplayMode`.
pub const VALID_TOOLBAR_DISPLAY_MODES: &[&str] = &[
    "iconOnly",
    "iconAndLabel",
    "labelOnly",
    "default",
];

/// The commands of the toolbar's tools.
fn tool_commands() -> [&'static str; 8] {
    TOOLS.map(|(command, ..)| command)
}

fn normalize_tool_segment(raw: &str) -> Result<String, String> {
    match tool_index(raw) {
        Some(i) => Ok(TOOLS[i].0.into()),
        None => Err(format!(
            "Unknown tool segment {raw:?}; valid tools: {}",
            tool_commands().join(", ")
        )),
    }
}

/// Per-item appearance override for a built-in native toolbar button
/// (e.g. turning `"export"` into Final Cut Pro's Share button with icon
/// `"square.and.arrow.up"` and empty/custom label).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolbarItemOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

/// Programmatic override for the window toolbar.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolbarOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "toolSegments")]
    pub tool_segments: Option<Vec<String>>,
    /// Every tool there was when `tool_segments` was chosen: a tool added by
    /// a later update shows beside the chosen ones (`effective_tool_segments`).
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "knownTools")]
    pub known_tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", alias = "customItems")]
    pub custom_items: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centered: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "displayMode")]
    pub display_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "hideExtensionItems"
    )]
    pub hide_extension_items: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        alias = "itemOverrides",
        alias = "items",
        alias = "mods"
    )]
    pub item_overrides: BTreeMap<String, ToolbarItemOverride>,
    /// The Home button (the strip's first cell, left of the project name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<Box<HomeButtonOverride>>,
    /// The project name in the bar (name, "Edited" subtitle, menu chevron).
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "projectTitle")]
    pub project_title: Option<Box<ProjectTitleOverride>>,
    /// The menu under the project name.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "projectMenu")]
    pub project_menu: Option<Box<ProjectMenuOverride>>,
    /// The Settings gear: always shown at the top right; only its glass
    /// (the capsule behind the icon) can be turned off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Box<SettingsButtonOverride>>,
}

/// The Home button: `None` fields keep Powermove's (house, "Projects",
/// command `projects`, shown).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HomeButtonOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    /// An SF Symbol (or Powermove glyph) name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    /// A command id the button runs instead of opening Home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// The project name cell: `None` fields keep the default (all shown).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectTitleOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    /// The state line under the name ("Edited", "Saving…").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_subtitle: Option<bool>,
    /// The ⌄ glyph after the name (the menu still opens on a click).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_chevron: Option<bool>,
}

/// The project name's menu. `items: None` keeps Powermove's entries.
/// Each item is `{ builtin: <PROJECT_MENU_BUILTINS> }`, `{ separator: true }`
/// or `{ label, command }`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectMenuOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Value>>,
    /// Whether the Recent block shows (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent: Option<bool>,
    /// How many recent projects it lists (1–10, default 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_count: Option<u8>,
}

/// The Settings gear. It can't be hidden or moved; its glass can go.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsButtonOverride {
    /// `false` draws the gear without the Liquid Glass capsule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass: Option<bool>,
}

/// Entries a project menu item may name with `{ builtin }`.
pub const PROJECT_MENU_BUILTINS: [&str; 10] = [
    "home",
    "open",
    "newProject",
    "newWindow",
    "recent",
    "rename",
    "revealInFinder",
    "projectSettings",
    "export",
    "close",
];

/// Overlays a patch object on an optional sub-setting: `null` resets it,
/// a `null` field resets that field, other fields replace theirs. Unknown
/// fields are an error naming the valid ones.
fn merge_sub<T>(current: &Option<T>, patch: &Value, what: &str, keys: &[&str]) -> Result<Option<T>, String>
where
    T: Serialize + serde::de::DeserializeOwned + Default,
{
    if patch.is_null() {
        return Ok(None);
    }
    let obj = patch
        .as_object()
        .ok_or_else(|| format!("Toolbar {what} must be an object or null"))?;
    if let Some(bad) = obj.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(format!(
            "Unknown toolbar {what} field {bad:?}. Valid fields: {}",
            keys.join(", ")
        ));
    }
    let mut base = match current {
        Some(c) => serde_json::to_value(c).map_err(|e| format!("Toolbar {what}: {e}"))?,
        None => json!({}),
    };
    if let Some(map) = base.as_object_mut() {
        for (k, v) in obj {
            if v.is_null() {
                map.remove(k);
            } else {
                map.insert(k.clone(), v.clone());
            }
        }
    }
    serde_json::from_value(base).map(Some).map_err(|e| format!("Toolbar {what}: {e}"))
}

fn validate_project_menu_item(item: &Value) -> Result<(), String> {
    let obj = item.as_object().ok_or_else(|| {
        "Project menu items are objects: { builtin }, { separator: true } or { label, command }".to_owned()
    })?;
    if obj.get("separator").and_then(Value::as_bool) == Some(true) {
        return if obj.len() == 1 {
            Ok(())
        } else {
            Err("A project menu separator takes no other fields".into())
        };
    }
    if let Some(b) = obj.get("builtin") {
        let name = b.as_str().unwrap_or_default();
        if !PROJECT_MENU_BUILTINS.contains(&name) {
            return Err(format!(
                "Unknown project menu builtin {b}. Valid: {}",
                PROJECT_MENU_BUILTINS.join(", ")
            ));
        }
        if let Some(bad) = obj.keys().find(|k| !matches!(k.as_str(), "builtin" | "label")) {
            return Err(format!("A builtin project menu item takes only builtin and label, not {bad:?}"));
        }
        return Ok(());
    }
    let label = obj.get("label").and_then(Value::as_str).unwrap_or_default().trim();
    let command = obj.get("command").and_then(Value::as_str).unwrap_or_default().trim();
    if label.is_empty() || command.is_empty() {
        return Err("A custom project menu item needs a non-empty label and command".into());
    }
    if let Some(reason) = is_protected_command(command) {
        return Err(format!("Project menu command {command:?} is rejected: {reason}"));
    }
    if let Some(bad) = obj.keys().find(|k| !matches!(k.as_str(), "label" | "command" | "id")) {
        return Err(format!("A custom project menu item takes label, command and id, not {bad:?}"));
    }
    Ok(())
}

fn parse_string_list(value: &Value, field: &str) -> Result<Vec<String>, String> {
    let arr = value
        .as_array()
        .ok_or_else(|| format!("Toolbar {field} must be an array of strings or null"))?;
    arr.iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("Toolbar {field} entries must be strings"))
        })
        .collect()
}

fn validate_chrome_item(item: &Value, context: &str) -> Result<(), String> {
    if let Some(raw) = item.as_str() {
        if let Some(reason) = is_protected_ui_target(raw).or_else(|| is_protected_command(raw)) {
            return Err(format!("{context} {raw:?} is rejected: {reason}"));
        }
        return Ok(());
    }
    if let Some(obj) = item.as_object() {
        for key in ["id", "target", "panel", "route"] {
            if let Some(val) = obj.get(key).and_then(Value::as_str)
                && let Some(reason) = is_protected_ui_target(val)
            {
                return Err(format!(
                    "{context} {key}={val:?} is rejected: {reason}"
                ));
            }
        }
        for key in ["command", "action", "cmd"] {
            if let Some(val) = obj.get(key).and_then(Value::as_str)
                && let Some(reason) =
                    is_protected_command(val).or_else(|| is_protected_ui_target(val))
            {
                return Err(format!(
                    "{context} {key}={val:?} is rejected: {reason}"
                ));
            }
        }
    }
    Ok(())
}

fn validate_toolbar_custom_item(item: &Value) -> Result<(), String> {
    validate_chrome_item(item, "Toolbar custom item")
}

/// The tools there were before choices recorded what they chose from: a
/// choice saved without `known_tools` chose from these.
const TOOLS_BEFORE_KNOWN: &[&str] = &[
    "toolSelect", "toolAnchor", "toolShape", "toolPen", "toolText", "toolHand", "toolZoom", "toolRotate",
];
/// The timeline columns there were before choices recorded theirs.
const COLUMNS_BEFORE_KNOWN: &[&str] = &[
    "visibility", "audio", "solo", "lock", "shy", "motionBlur", "threeD", "parent", "blendMode", "inOut",
    "duration", "label",
];

/// `chosen`, then whatever `all` has that the choice didn't know of: what an
/// update added since shows rather than being left out of a saved choice.
fn chosen_plus_new(chosen: &[String], known: Option<&[String]>, before: &[&str], all: &[&str]) -> Vec<String> {
    let knew = |id: &str| match known {
        Some(known) => known.iter().any(|k| k == id),
        None => before.contains(&id),
    };
    let mut out = chosen.to_vec();
    out.extend(all.iter().filter(|id| !knew(id) && !chosen.iter().any(|c| c == *id)).map(|id| (*id).to_owned()));
    out
}

impl ToolbarOverride {
    /// The tools the toolbar shows: the chosen ones and any added since.
    pub fn effective_tool_segments(&self) -> Option<Vec<String>> {
        let chosen = self.tool_segments.as_ref()?;
        Some(chosen_plus_new(chosen, self.known_tools.as_deref(), TOOLS_BEFORE_KNOWN, &tool_commands()))
    }
    /// Returns `true` when no toolbar override fields are set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Validates toolbar override fields against supported AppKit options and
    /// `"settings"` / protected surface exclusions.
    pub fn validate(&self) -> Result<(), String> {
        for id in &self.hidden {
            if id.eq_ignore_ascii_case("settings") {
                return Err("settings toolbar item is protected and cannot be hidden".into());
            }
            if let Some(reason) = is_protected_ui_target(id) {
                return Err(format!("Toolbar item {id:?} cannot be hidden: {reason}"));
            }
        }
        if let Some(segments) = &self.tool_segments {
            for seg in segments {
                normalize_tool_segment(seg)?;
            }
        }
        if let Some(centered) = &self.centered {
            for id in centered {
                if id.eq_ignore_ascii_case("settings") || is_protected_ui_target(id).is_some() {
                    return Err(format!(
                        "Toolbar item {id:?} is protected and cannot be moved"
                    ));
                }
            }
        }
        for item in &self.custom_items {
            validate_toolbar_custom_item(item)?;
        }
        for target in self.item_overrides.keys() {
            if target.eq_ignore_ascii_case("settings") || is_protected_ui_target(target).is_some() {
                return Err(format!(
                    "Toolbar item {target:?} is protected and cannot be modified"
                ));
            }
        }
        if let Some(style) = self.style.as_deref()
            && !VALID_TOOLBAR_STYLES.contains(&style)
        {
            return Err(format!(
                "Invalid toolbar style {style:?}; valid options: {}",
                VALID_TOOLBAR_STYLES.join(", ")
            ));
        }
        if let Some(home) = &self.home {
            if home.icon.as_deref().is_some_and(|i| i.trim().is_empty()) {
                return Err("Toolbar home icon must be a non-empty symbol name".into());
            }
            if let Some(command) = home.command.as_deref() {
                if command.trim().is_empty() {
                    return Err("Toolbar home command must be a non-empty command id".into());
                }
                if let Some(reason) = is_protected_command(command) {
                    return Err(format!("Toolbar home command {command:?} is rejected: {reason}"));
                }
            }
        }
        if let Some(menu) = &self.project_menu {
            if let Some(items) = &menu.items {
                if items.len() > 32 {
                    return Err("A project menu holds at most 32 items".into());
                }
                for item in items {
                    validate_project_menu_item(item)?;
                }
            }
            if let Some(n) = menu.recent_count
                && !(1..=10).contains(&n)
            {
                return Err("Project menu recentCount must be 1–10".into());
            }
        }
        if let Some(display_mode) = self.display_mode.as_deref()
            && !VALID_TOOLBAR_DISPLAY_MODES.contains(&display_mode)
        {
            return Err(format!(
                "Invalid toolbar displayMode {display_mode:?}; valid options: {}",
                VALID_TOOLBAR_DISPLAY_MODES.join(", ")
            ));
        }
        Ok(())
    }

    /// Merges a partial JSON patch into `self` transactionally and validates it.
    pub fn apply_patch(&mut self, patch: &Value) -> Result<(), String> {
        let obj = patch
            .as_object()
            .ok_or_else(|| "Toolbar patch must be a JSON object".to_owned())?;
        let mut next = self.clone();
        if let Some(v) = obj.get("order") {
            next.order = if v.is_null() {
                None
            } else {
                Some(parse_string_list(v, "order")?)
            };
        }
        if let Some(v) = obj.get("hidden") {
            next.hidden = if v.is_null() {
                Vec::new()
            } else {
                parse_string_list(v, "hidden")?
            };
        }
        if let Some(v) = obj
            .get("toolSegments")
            .or_else(|| obj.get("tool_segments"))
        {
            next.tool_segments = if v.is_null() {
                None
            } else {
                let raw = parse_string_list(v, "toolSegments")?;
                let normalized = raw
                    .iter()
                    .map(|s| normalize_tool_segment(s))
                    .collect::<Result<Vec<_>, _>>()?;
                Some(normalized)
            };
            next.known_tools = next
                .tool_segments
                .as_ref()
                .map(|_| tool_commands().map(str::to_owned).to_vec());
        }
        if let Some(v) = obj
            .get("customItems")
            .or_else(|| obj.get("custom_items"))
        {
            next.custom_items = if v.is_null() {
                Vec::new()
            } else {
                v.as_array()
                    .cloned()
                    .ok_or_else(|| "Toolbar customItems must be an array or null".to_owned())?
            };
        }
        if let Some(v) = obj.get("centered") {
            next.centered = if v.is_null() {
                None
            } else {
                Some(parse_string_list(v, "centered")?)
            };
        }
        if let Some(v) = obj.get("style") {
            next.style = if v.is_null() {
                None
            } else {
                Some(
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "Toolbar style must be a string or null".to_owned())?,
                )
            };
        }
        if let Some(v) = obj
            .get("displayMode")
            .or_else(|| obj.get("display_mode"))
        {
            next.display_mode = if v.is_null() {
                None
            } else {
                Some(
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "Toolbar displayMode must be a string or null".to_owned())?,
                )
            };
        }
        if let Some(v) = obj.get("visible") {
            next.visible = if v.is_null() {
                None
            } else {
                Some(
                    v.as_bool()
                        .ok_or_else(|| "Toolbar visible must be a boolean or null".to_owned())?,
                )
            };
        }
        if let Some(v) = obj
            .get("hideExtensionItems")
            .or_else(|| obj.get("hide_extension_items"))
        {
            next.hide_extension_items = if v.is_null() {
                None
            } else {
                Some(v.as_bool().ok_or_else(|| {
                    "Toolbar hideExtensionItems must be a boolean or null".to_owned()
                })?)
            };
        }
        if let Some(v) = obj
            .get("itemOverrides")
            .or_else(|| obj.get("item_overrides"))
            .or_else(|| obj.get("items"))
            .or_else(|| obj.get("mods"))
        {
            if v.is_null() {
                next.item_overrides.clear();
            } else if let Some(map) = v.as_object() {
                for (target, raw) in map {
                    if raw.is_null() {
                        next.item_overrides.remove(target);
                        continue;
                    }
                    let item_obj = raw.as_object().ok_or_else(|| {
                        format!("Toolbar itemOverrides[{target:?}] must be an object or null")
                    })?;
                    let mut entry = next
                        .item_overrides
                        .get(target)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(val) = item_obj.get("label") {
                        entry.label = if val.is_null() {
                            None
                        } else {
                            val.as_str().map(str::to_owned)
                        };
                    }
                    if let Some(val) = item_obj.get("icon") {
                        entry.icon = if val.is_null() {
                            None
                        } else {
                            val.as_str().map(str::to_owned)
                        };
                    }
                    if let Some(val) = item_obj.get("tooltip") {
                        entry.tooltip = if val.is_null() {
                            None
                        } else {
                            val.as_str().map(str::to_owned)
                        };
                    }
                    if let Some(val) = item_obj.get("badge") {
                        entry.badge = if val.is_null() {
                            None
                        } else {
                            val.as_str().map(str::to_owned)
                        };
                    }
                    if let Some(val) = item_obj.get("hidden") {
                        entry.hidden = if val.is_null() {
                            None
                        } else {
                            val.as_bool()
                        };
                    }
                    next.item_overrides.insert(target.clone(), entry);
                }
            } else {
                return Err("Toolbar itemOverrides must be an object or null".to_owned());
            }
        }
        if let Some(v) = obj.get("home") {
            next.home = merge_sub(&next.home, v, "home", &["visible", "icon", "tooltip", "command"])?;
        }
        if let Some(v) = obj.get("projectTitle").or_else(|| obj.get("project_title")) {
            next.project_title = merge_sub(
                &next.project_title,
                v,
                "projectTitle",
                &["visible", "showSubtitle", "showChevron"],
            )?;
        }
        if let Some(v) = obj.get("projectMenu").or_else(|| obj.get("project_menu")) {
            next.project_menu =
                merge_sub(&next.project_menu, v, "projectMenu", &["items", "recent", "recentCount"])?;
        }
        if let Some(v) = obj.get("settings") {
            if v.get("visible").is_some_and(|b| b == &Value::Bool(false))
                || v.get("hidden").is_some_and(|b| b == &Value::Bool(true))
            {
                return Err("The Settings gear always shows at the top right and can't be hidden; only its glass can go: { settings: { glass: false } }".into());
            }
            next.settings = merge_sub(&next.settings, v, "settings", &["glass"])?;
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Serializes the toolbar state in the camelCase shape expected by MCP & panel bridge.
    pub fn to_camel_json(&self) -> Value {
        json!({
            "order": self.order,
            "hidden": self.hidden,
            "toolSegments": self.tool_segments,
            "customItems": self.custom_items,
            "centered": self.centered,
            "style": self.style,
            "displayMode": self.display_mode,
            "visible": self.visible,
            "hideExtensionItems": self.hide_extension_items,
            "itemOverrides": self.item_overrides,
            "home": self.home,
            "projectTitle": self.project_title,
            "projectMenu": self.project_menu,
            "settings": self.settings,
        })
    }
}

/// Programmatic override for the status bar.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StatusBarOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, alias = "hideDefaults", skip_serializing_if = "Option::is_none")]
    pub hide_defaults: Option<bool>,
    #[serde(default, alias = "hideState", skip_serializing_if = "Option::is_none")]
    pub hide_state: Option<bool>,
    #[serde(default, alias = "hideDimensions", skip_serializing_if = "Option::is_none")]
    pub hide_dimensions: Option<bool>,
    #[serde(default, alias = "hideWorkspace", skip_serializing_if = "Option::is_none")]
    pub hide_workspace: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Value>>,
}

impl StatusBarOverride {
    /// Applies a camelCase or snake_case JSON patch to this status bar override.
    pub fn apply_patch(&mut self, p: &Value) {
        if let Some(v) = p.get("visible").and_then(Value::as_bool) {
            self.visible = Some(v);
        }
        if let Some(v) = p
            .get("hideDefaults")
            .or_else(|| p.get("hide_defaults"))
            .and_then(Value::as_bool)
        {
            self.hide_defaults = Some(v);
        }
        if let Some(v) = p
            .get("hideState")
            .or_else(|| p.get("hide_state"))
            .and_then(Value::as_bool)
        {
            self.hide_state = Some(v);
        }
        if let Some(v) = p
            .get("hideDimensions")
            .or_else(|| p.get("hide_dimensions"))
            .and_then(Value::as_bool)
        {
            self.hide_dimensions = Some(v);
        }
        if let Some(v) = p
            .get("hideWorkspace")
            .or_else(|| p.get("hide_workspace"))
            .and_then(Value::as_bool)
        {
            self.hide_workspace = Some(v);
        }
        if let Some(items) = p.get("items").and_then(Value::as_array) {
            self.items = Some(items.clone());
        } else if p.get("id").is_some() || p.get("text").is_some() {
            let mut list = self.items.clone().unwrap_or_default();
            let item_id = p["id"].as_str().unwrap_or("agent").to_owned();
            list.retain(|x| x["id"].as_str() != Some(item_id.as_str()));
            let mut item = p.clone();
            if item.get("id").is_none() {
                item["id"] = json!(item_id);
            }
            list.push(item);
            self.items = Some(list);
        }
    }

    /// Serializes the status bar override in the camelCase shape expected by MCP & panel bridge.
    pub fn to_camel_json(&self) -> Value {
        json!({
            "visible": self.visible,
            "hideDefaults": self.hide_defaults.unwrap_or(false),
            "hideState": self.hide_state.unwrap_or(self.hide_defaults.unwrap_or(false)),
            "hideDimensions": self.hide_dimensions.unwrap_or(self.hide_defaults.unwrap_or(false)),
            "hideWorkspace": self.hide_workspace.unwrap_or(self.hide_defaults.unwrap_or(false)),
            "items": self.items.as_deref().unwrap_or(&[]),
        })
    }
}

/// Programmatic override for timeline chrome sizing and per-section visibility.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineChromeOverride {
    #[serde(default, alias = "rowHeight", skip_serializing_if = "Option::is_none")]
    pub row_height: Option<f64>,
    #[serde(default, alias = "clipRadius", skip_serializing_if = "Option::is_none")]
    pub clip_radius: Option<f64>,
    #[serde(default, alias = "gutterWidth", skip_serializing_if = "Option::is_none")]
    pub gutter_width: Option<f64>,
    #[serde(default, alias = "rulerHeight", skip_serializing_if = "Option::is_none")]
    pub ruler_height: Option<f64>,
    #[serde(default, alias = "keyframeSize", skip_serializing_if = "Option::is_none")]
    pub keyframe_size: Option<f64>,
    #[serde(default, alias = "showTransport", skip_serializing_if = "Option::is_none")]
    pub show_transport: Option<bool>,
    #[serde(default, alias = "showTimecode", skip_serializing_if = "Option::is_none")]
    pub show_timecode: Option<bool>,
    #[serde(default, alias = "showZoomSlider", skip_serializing_if = "Option::is_none")]
    pub show_zoom_slider: Option<bool>,
    #[serde(default, alias = "showFooter", skip_serializing_if = "Option::is_none")]
    pub show_footer: Option<bool>,
    #[serde(default, alias = "showGraphToggle", skip_serializing_if = "Option::is_none")]
    pub show_graph_toggle: Option<bool>,
    #[serde(default, alias = "showModeSwitch", skip_serializing_if = "Option::is_none")]
    pub show_mode_switch: Option<bool>,
    #[serde(default, alias = "showCompTabs", skip_serializing_if = "Option::is_none")]
    pub show_comp_tabs: Option<bool>,
    #[serde(default, alias = "showEmptyPrompt", skip_serializing_if = "Option::is_none")]
    pub show_empty_prompt: Option<bool>,
    /// Ordered list of inline layer columns to display in the timeline outline
    /// (e.g. `["visibility","audio","solo","lock","shy","threeD","blendMode","parent","inOut","duration","label"]`).
    /// `None` uses Powermove's default switch set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,
    /// Every column there was when `columns` was chosen (see `effective_columns`).
    #[serde(default, alias = "knownColumns", skip_serializing_if = "Option::is_none")]
    pub known_columns: Option<Vec<String>>,
    #[serde(default, alias = "showColumnHeaders", skip_serializing_if = "Option::is_none")]
    pub show_column_headers: Option<bool>,
    /// Show or hide the left track/layer header column (`false` collapses it to
    /// 0 px, as in Final Cut Pro's magnetic timeline).
    #[serde(
        default,
        alias = "showHeaders",
        alias = "showTrackHeaders",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_headers: Option<bool>,
    /// Optional Final Cut Pro magnetic-timeline visual mode (primary storyline
    /// emphasis with clean connected-clip lanes and zero track headers by default).
    #[serde(
        default,
        alias = "magneticStyle",
        alias = "magnetic",
        skip_serializing_if = "Option::is_none"
    )]
    pub magnetic_style: Option<bool>,
    /// A beat grid drawn through every track (an interface aid, not project
    /// content): `beats` and `downbeats` in composition seconds, as
    /// `pm.audio.beats` finds them. Downbeats draw stronger, numbered by bar.
    #[serde(default, alias = "beatGrid", skip_serializing_if = "Option::is_none")]
    pub beat_grid: Option<BeatGrid>,
    /// "detailed": track headers as a pro editor draws them (a V1/A1 badge,
    /// the track's name, its clip count or Solo and Mute). Absent: Powermove's.
    #[serde(default, alias = "trackHeaders", skip_serializing_if = "Option::is_none")]
    pub track_headers: Option<String>,
    /// A video clip's own sound shows as a linked clip on an audio track
    /// under it (Resolve, Premiere): a view of the same clip.
    #[serde(default, alias = "linkedAudio", skip_serializing_if = "Option::is_none")]
    pub linked_audio: Option<bool>,
    /// The ruler counts in timecode (00:00:05:00), as Resolve, Premiere and
    /// Final Cut label theirs, not minutes and seconds.
    #[serde(default, alias = "rulerTimecode", skip_serializing_if = "Option::is_none")]
    pub ruler_timecode: Option<bool>,
    /// Clip bar fill per layer kind (`text`, `shape`, `video`, `image`,
    /// `audio`, `solid`, `precomp`, …) as `#rrggbb`; kinds left out keep
    /// their default hue. Scoped to the timeline.
    #[serde(default, alias = "clipColors", skip_serializing_if = "Option::is_none")]
    pub clip_colors: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default, alias = "clipColorMode", skip_serializing_if = "Option::is_none")]
    pub clip_color_mode: Option<String>,
    /// The timeline's current-time readout size in points.
    #[serde(default, alias = "timecodeSize", skip_serializing_if = "Option::is_none")]
    pub timecode_size: Option<f64>,
}

/// Layer kinds a `clipColors` entry may name.
pub const CLIP_COLOR_KINDS: [&str; 13] = [
    "text", "shape", "video", "sequence", "image", "captions", "audio", "solid",
    "adjustment", "effect", "shader", "extension", "precomp",
];

/// Parses a `#rrggbb` / `rrggbb` colour.
pub fn parse_hex_colour(raw: &str) -> Option<u32> {
    let hex = raw.trim().trim_start_matches('#');
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

/// Validates a timeline `columns` value: `null` resets to Powermove's
/// default switch set; an array names columns (aliases accepted). An
/// unknown name is an error that lists the valid ones — never silently
/// dropped, so an agent can't mistake a typo for a missing feature.
pub fn timeline_columns(val: &Value) -> Result<Option<Vec<String>>, String> {
    if val.is_null() {
        return Ok(None);
    }
    let arr = val
        .as_array()
        .ok_or_else(|| "timeline columns must be an array of column names or null".to_owned())?;
    let mut cols: Vec<String> = Vec::new();
    let mut unknown = Vec::new();
    for item in arr {
        match item.as_str().and_then(normalize_timeline_column) {
            Some(s) if !cols.iter().any(|c| c == s) => cols.push(s.to_owned()),
            Some(_) => {}
            None => unknown.push(item.to_string()),
        }
    }
    if unknown.is_empty() {
        Ok(Some(cols))
    } else {
        Err(format!(
            "Unknown timeline column {}. Valid columns: {} (aliases: mode→blendMode, 3d→threeD, mblur→motionBlur, eye→visibility). Effect (fx), track matte and other switches not listed can be added by forking the built-in timeline (fork_builtin_extension id \"timeline\").",
            unknown.join(", "),
            TIMELINE_COLUMNS.join(", ")
        ))
    }
}

/// Validates a `clipColors` value (`null` resets).
pub fn clip_colors(
    val: &Value,
) -> Result<Option<std::collections::BTreeMap<String, String>>, String> {
    if val.is_null() {
        return Ok(None);
    }
    let map = val
        .as_object()
        .ok_or_else(|| "clipColors must map layer kinds to \"#rrggbb\" colours".to_owned())?;
    let mut out = std::collections::BTreeMap::new();
    for (kind, colour) in map {
        let kind_l = kind.to_ascii_lowercase();
        if !CLIP_COLOR_KINDS.contains(&kind_l.as_str()) {
            return Err(format!(
                "Unknown clipColors kind {kind}. Valid kinds: {}.",
                CLIP_COLOR_KINDS.join(", ")
            ));
        }
        let text = colour.as_str().unwrap_or_default();
        let rgb = parse_hex_colour(text)
            .ok_or_else(|| format!("clipColors.{kind} must be \"#rrggbb\", got {colour}."))?;
        out.insert(kind_l, format!("#{rgb:06x}"));
    }
    Ok(Some(out))
}

/// Beat and bar lines for the timeline (`chrome.timeline.beatGrid`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BeatGrid {
    #[serde(default)]
    pub beats: Vec<f64>,
    #[serde(default)]
    pub downbeats: Vec<f64>,
}

impl BeatGrid {
    /// At most this many lines of each kind (a long song at a fast tempo).
    pub const MOST: usize = 4000;
    fn parse(value: &Value) -> Option<Self> {
        let times = |key: &str| -> Vec<f64> {
            let mut v: Vec<f64> = value[key]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_f64).filter(|t| t.is_finite() && *t >= 0.).collect())
                .unwrap_or_default();
            v.sort_by(f64::total_cmp);
            v.dedup();
            v.truncate(Self::MOST);
            v
        };
        let grid = Self { beats: times("beats"), downbeats: times("downbeats") };
        (!grid.beats.is_empty() || !grid.downbeats.is_empty()).then_some(grid)
    }
}

pub const TIMELINE_COLUMNS: [&str; 12] = [
    "visibility",
    "audio",
    "solo",
    "lock",
    "shy",
    "motionBlur",
    "threeD",
    "parent",
    "blendMode",
    "inOut",
    "duration",
    "label",
];

fn normalize_timeline_column(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "visibility" | "video" | "eye" | "on" => Some("visibility"),
        "audio" | "mute" | "speaker" => Some("audio"),
        "solo" => Some("solo"),
        "lock" | "locked" => Some("lock"),
        "shy" => Some("shy"),
        "motionblur" | "motion_blur" | "mblur" => Some("motionBlur"),
        "threed" | "3d" | "three_d" => Some("threeD"),
        "parent" | "parentlink" | "parent_link" => Some("parent"),
        "blendmode" | "blend" | "mode" | "blend_mode" => Some("blendMode"),
        "inout" | "in_out" | "in" | "out" => Some("inOut"),
        "duration" | "dur" => Some("duration"),
        "label" | "color" | "labelcolor" => Some("label"),
        _ => None,
    }
}

/// The workspace record carries its timeline chrome (`chrome.timeline`, as
/// v1–3 stored it): the record is what the project's workspace becomes, and
/// the timeline reads its columns, headers and metrics from there.
fn carry_timeline_chrome(record: &mut Value, timeline: &TimelineChromeOverride) {
    if timeline.is_empty() {
        return;
    }
    if !record["chrome"].is_object() {
        record["chrome"] = json!({});
    }
    record["chrome"]["timeline"] = timeline.to_camel_json();
}

impl TimelineChromeOverride {
    /// The columns the timeline shows: the chosen ones and any added since.
    pub fn effective_columns(&self) -> Option<Vec<String>> {
        let chosen = self.columns.as_ref()?;
        Some(chosen_plus_new(chosen, self.known_columns.as_deref(), COLUMNS_BEFORE_KNOWN, &TIMELINE_COLUMNS))
    }
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn apply_patch(&mut self, p: &Value) {
        let num = |a: &str, b: &str, low: f64, high: f64| {
            p.get(a)
                .or_else(|| p.get(b))
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
                .map(|n| n.clamp(low, high))
        };
        let flag = |a: &str, b: &str| p.get(a).or_else(|| p.get(b)).and_then(Value::as_bool);
        if let Some(n) = num("rowHeight", "row_height", 16.0, 120.0) {
            self.row_height = Some(n);
        }
        if let Some(n) = num("clipRadius", "clip_radius", 0.0, 24.0) {
            self.clip_radius = Some(n);
        }
        if let Some(n) = num("gutterWidth", "gutter_width", 0.0, 600.0) {
            self.gutter_width = Some(n);
            if n <= 0.5 {
                self.show_headers = Some(false);
            } else if self.show_headers == Some(false) {
                self.show_headers = Some(true);
            }
        }
        if let Some(n) = num("rulerHeight", "ruler_height", 16.0, 64.0) {
            self.ruler_height = Some(n);
        }
        if let Some(n) = num("keyframeSize", "keyframe_size", 4.0, 24.0) {
            self.keyframe_size = Some(n);
        }
        if let Some(b) = flag("showTransport", "show_transport") {
            self.show_transport = Some(b);
        }
        if let Some(b) = flag("showTimecode", "show_timecode") {
            self.show_timecode = Some(b);
        }
        if let Some(b) = flag("showZoomSlider", "show_zoom_slider") {
            self.show_zoom_slider = Some(b);
        }
        if let Some(b) = flag("showFooter", "show_footer") {
            self.show_footer = Some(b);
        }
        if let Some(b) = flag("showGraphToggle", "show_graph_toggle") {
            self.show_graph_toggle = Some(b);
        }
        if let Some(b) = flag("showModeSwitch", "show_mode_switch") {
            self.show_mode_switch = Some(b);
        }
        if let Some(b) = flag("showCompTabs", "show_comp_tabs") {
            self.show_comp_tabs = Some(b);
        }
        if let Some(b) = flag("showEmptyPrompt", "show_empty_prompt") {
            self.show_empty_prompt = Some(b);
        }
        if let Some(val) = p.get("columns")
            && let Ok(cols) = timeline_columns(val)
        {
            self.columns = cols;
            if self.columns.is_some() {
                self.known_columns = Some(TIMELINE_COLUMNS.iter().map(|c| (*c).to_owned()).collect());
            }
        }
        if let Some(b) = flag("showColumnHeaders", "show_column_headers") {
            self.show_column_headers = Some(b);
        }
        if let Some(b) = p
            .get("showHeaders")
            .or_else(|| p.get("show_headers"))
            .or_else(|| p.get("showTrackHeaders"))
            .or_else(|| p.get("show_track_headers"))
            .and_then(Value::as_bool)
        {
            self.show_headers = Some(b);
            if !b {
                self.gutter_width = Some(0.0);
            } else if self.gutter_width.is_some_and(|w| w <= 0.5) {
                self.gutter_width = None;
            }
        }
        if let Some(b) = p
            .get("magneticStyle")
            .or_else(|| p.get("magnetic_style"))
            .or_else(|| p.get("magnetic"))
            .and_then(Value::as_bool)
        {
            self.magnetic_style = Some(b);
        }
        if let Some(grid) = p.get("beatGrid").or_else(|| p.get("beat_grid")) {
            self.beat_grid = BeatGrid::parse(grid);
        }
        if let Some(on) = p.get("linkedAudio").or_else(|| p.get("linked_audio")) {
            self.linked_audio = on.as_bool().filter(|on| *on);
        }
        if let Some(on) = p.get("rulerTimecode").or_else(|| p.get("ruler_timecode")) {
            self.ruler_timecode = on.as_bool().filter(|on| *on);
        }
        if let Some(style) = p.get("trackHeaders").or_else(|| p.get("track_headers")) {
            self.track_headers = style.as_str().filter(|s| *s == "detailed").map(str::to_owned);
        }
        if let Some(val) = p.get("clipColors").or_else(|| p.get("clip_colors"))
            && let Ok(colours) = clip_colors(val)
        {
            self.clip_colors = colours;
        }
        if let Some(val) = p.get("clipColorMode").or_else(|| p.get("clip_color_mode")) {
            if val.is_null() { self.clip_color_mode = None; }
            else if let Some(mode @ ("type" | "label")) = val.as_str() {
                self.clip_color_mode = Some(mode.to_owned());
            }
        }
        if let Some(n) = num("timecodeSize", "timecode_size", 9.0, 48.0) {
            self.timecode_size = Some(n);
        }
    }

    /// [`Self::apply_patch`] that refuses a patch with an invalid
    /// `columns` or `clipColors` instead of quietly skipping that part.
    pub fn apply_checked(&mut self, p: &Value) -> Result<(), String> {
        if let Some(val) = p.get("columns") {
            timeline_columns(val)?;
        }
        if let Some(val) = p.get("clipColors").or_else(|| p.get("clip_colors")) {
            clip_colors(val)?;
        }
        if let Some(val) = p.get("clipColorMode").or_else(|| p.get("clip_color_mode"))
            && !val.is_null() && !matches!(val.as_str(), Some("type" | "label"))
        {
            return Err("clipColorMode must be type or label".into());
        }
        self.apply_patch(p);
        Ok(())
    }

    pub fn to_camel_json(&self) -> Value {
        let effective_gutter = if self.show_headers == Some(false) {
            0.0
        } else {
            self.gutter_width.unwrap_or(220.0)
        };
        json!({
            "rowHeight": self.row_height.unwrap_or(28.0),
            "clipRadius": self.clip_radius.unwrap_or(4.0),
            "gutterWidth": effective_gutter,
            "rulerHeight": self.ruler_height.unwrap_or(24.0),
            "keyframeSize": self.keyframe_size.unwrap_or(8.0),
            "showTransport": self.show_transport.unwrap_or(true),
            "showTimecode": self.show_timecode.unwrap_or(true),
            "showZoomSlider": self.show_zoom_slider.unwrap_or(true),
            "showFooter": self.show_footer.unwrap_or(false),
            "showGraphToggle": self.show_graph_toggle.unwrap_or(true),
            "showModeSwitch": self.show_mode_switch.unwrap_or(true),
            "showCompTabs": self.show_comp_tabs.unwrap_or(true),
            "showEmptyPrompt": self.show_empty_prompt.unwrap_or(true),
            "columns": self.effective_columns(),
            "showColumnHeaders": self.show_column_headers.unwrap_or(false),
            "showHeaders": self.show_headers.unwrap_or(effective_gutter > 0.5),
            "magneticStyle": self.magnetic_style.unwrap_or(false),
            "beatGrid": self.beat_grid,
            "trackHeaders": self.track_headers,
            "linkedAudio": self.linked_audio.unwrap_or(false),
            "rulerTimecode": self.ruler_timecode.unwrap_or(false),
            "clipColors": self.clip_colors,
            "clipColorMode": self.clip_color_mode.as_deref().unwrap_or("type"),
            "timecodeSize": self.timecode_size,
        })
    }
}

/// Geometry and visibility for a popped-out floating panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FloatingPanelRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default = "default_true")]
    pub visible: bool,
}

/// Serializable chrome customization state for headers, toolbar, status bar,
/// timeline chrome, and floating panels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EditorChromeState {
    #[serde(default, alias = "panelHeaders", skip_serializing_if = "BTreeMap::is_empty")]
    pub panel_headers: BTreeMap<String, PanelHeaderOverride>,
    #[serde(default)]
    pub toolbar: ToolbarOverride,
    #[serde(default, alias = "statusBar")]
    pub status_bar: StatusBarOverride,
    #[serde(default, skip_serializing_if = "TimelineChromeOverride::is_empty")]
    pub timeline: TimelineChromeOverride,
    #[serde(default, alias = "floatingPanels", skip_serializing_if = "BTreeMap::is_empty")]
    pub floating_panels: BTreeMap<String, FloatingPanelRect>,
    /// The interface's words renamed (`pm.chrome.strings`): whole words and
    /// phrases as shown, to what this mod calls them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub strings: BTreeMap<String, String>,
    /// Built-in panels this mod's extension panels stand in for
    /// (`pm.panels.replace`): built-in id to the extension panel's id, put
    /// back in place each time that panel starts.
    #[serde(default, alias = "panelReplacements", skip_serializing_if = "BTreeMap::is_empty")]
    pub panel_replacements: BTreeMap<String, String>,
    /// The extensions this mod runs (its panels and background extensions):
    /// on while it is, off when it is turned off or a page without it is
    /// shown.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub extensions: std::collections::BTreeSet<String>,
    /// The custom interface that has the whole window (`pm.chrome.window`):
    /// one extension panel instead of the toolbar, docks and status bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowInterface>,
}

/// An extension panel drawn as the whole window. The standard interface stays
/// as it was underneath: Settings and the window controls always show over it,
/// and Settings ▸ Mods & Extensions turns it off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInterface {
    pub panel: String,
    /// Home, the project's name with its menu and the Agent stay in the title
    /// bar. Off for an interface that draws its own way to them.
    #[serde(default = "on_by_default")]
    pub navigation: bool,
}
fn on_by_default() -> bool {
    true
}
impl WindowInterface {
    /// The title bar over a custom interface: Home, the project's name, the
    /// Agent and Settings, looking as in the person's `standard` toolbar, and
    /// none of the standard interface's tools and panel buttons.
    pub fn toolbar(&self, standard: &ToolbarOverride) -> ToolbarOverride {
        let mut home = standard.home.clone();
        if let Some(home) = &mut home {
            home.visible = None;
        }
        let mut project_title = standard.project_title.clone();
        if let Some(title) = &mut project_title {
            title.visible = None;
        }
        ToolbarOverride {
            visible: Some(self.navigation),
            hidden: ["tools", "add", "tasks", "export", "panelLibrary"].map(str::to_owned).to_vec(),
            hide_extension_items: Some(true),
            home,
            project_title,
            project_menu: standard.project_menu.clone(),
            settings: standard.settings.clone(),
            ..Default::default()
        }
    }
    fn validate(&self) -> Result<(), String> {
        let id = self.panel.trim();
        if id.is_empty() {
            return Err("The window's interface needs a panel id".into());
        }
        if is_protected_ui_target(id).is_some() {
            return Err(format!("Panel {id:?} is protected and cannot be the window's interface"));
        }
        if crate::layout::PANELS.contains(&id) {
            return Err(format!(
                "{id:?} is a built-in panel. The window's interface is an extension panel: put the picture in it with <Viewer> from powermove/components"
            ));
        }
        Ok(())
    }
}

impl EditorChromeState {
    /// Validates all chrome overrides and rejects protected settings, system,
    /// and security targets.
    pub fn validate(&self) -> Result<(), String> {
        for panel_id in self.panel_headers.keys() {
            let id = panel_id.trim();
            if id.is_empty() {
                return Err("Panel header override id cannot be empty".into());
            }
            if id.eq_ignore_ascii_case("settings") || is_protected_ui_target(id).is_some() {
                return Err(format!("Panel header {id:?} is protected"));
            }
        }
        self.toolbar.validate()?;
        if let Some(items) = &self.status_bar.items {
            for item in items {
                validate_chrome_item(item, "Status bar item")?;
            }
        }
        for (panel_id, rect) in &self.floating_panels {
            validate_floating_target(panel_id, rect)?;
        }
        if let Some(window) = &self.window {
            window.validate()?;
        }
        Ok(())
    }

    /// Sets or merges a panel header override. `"settings"` is always protected.
    pub fn set_panel_header(
        &mut self,
        panel_id: &str,
        patch: PanelHeaderOverride,
    ) -> Result<(), String> {
        let id = panel_id.trim();
        if id.is_empty() {
            return Err("Panel id cannot be empty".into());
        }
        if id.eq_ignore_ascii_case("settings") || is_protected_ui_target(id).is_some() {
            return Err("settings panel header is protected".into());
        }
        self.panel_headers.insert(id.to_owned(), patch);
        Ok(())
    }

    /// Clears a single panel header override or all overrides when `None`.
    pub fn clear_panel_header(&mut self, panel_id: Option<&str>) {
        match panel_id {
            Some(id) => {
                self.panel_headers.remove(id);
            }
            None => self.panel_headers.clear(),
        }
    }

    /// Applies a toolbar override. `"settings"` can never be hidden.
    pub fn set_toolbar(&mut self, mut override_: ToolbarOverride) -> Result<(), String> {
        override_.validate()?;
        override_
            .hidden
            .retain(|id| !id.eq_ignore_ascii_case("settings"));
        self.toolbar = override_;
        Ok(())
    }

    /// Applies a status bar override.
    pub fn set_status_bar(&mut self, override_: StatusBarOverride) {
        self.status_bar = override_;
    }

    /// Applies a timeline chrome override.
    pub fn set_timeline(&mut self, override_: TimelineChromeOverride) {
        self.timeline = override_;
    }
}

/// Summary metadata returned by [`EditorControlPlane::list_workspaces`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub active: bool,
    pub scope: String,
}

/// Complete programmatic state of the Powermove editor shell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditorControlPlane {
    /// A local preference, never taken from an imported or saved interface.
    #[serde(skip)]
    pub close_extension_panels: bool,
    pub layout: Layout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximized_panel: Option<String>,
    pub active_tool: String,
    pub active_shape_variant: String,
    #[serde(default)]
    pub chrome: EditorChromeState,
    #[serde(default)]
    pub theme: ThemeOverride,
    #[serde(default)]
    pub keymap: Keymap,
    #[serde(default)]
    pub workspaces: Vec<Value>,
    pub active_workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_trash: Vec<String>,
    #[serde(default, skip_serializing_if = "ControlStyleRegistry::is_empty")]
    pub controls: ControlStyleRegistry,
}

impl Default for EditorControlPlane {
    fn default() -> Self {
        let workspaces = workspace::seeded(&[]);
        let active_workspace_id = workspace::FALLBACK.to_owned();
        let layout = workspace::preset(&active_workspace_id)
            .map(|r| workspace::layout(&r))
            .unwrap_or_else(|| Layout::preset(workspace::FALLBACK));
        Self {
            layout,
            close_extension_panels: false,
            maximized_panel: None,
            active_tool: "toolSelect".into(),
            active_shape_variant: "rect".into(),
            chrome: EditorChromeState::default(),
            theme: ThemeOverride::default(),
            keymap: Keymap::default(),
            workspaces,
            active_workspace_id,
            default_workspace_id: None,
            workspace_trash: Vec::new(),
            controls: ControlStyleRegistry::default(),
        }
    }
}

/// Atomic snapshot of all UI state (layout, chrome, theme, keymap, controls,
/// tools, workspaces) for script transaction rollback and Undo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub control_plane: EditorControlPlane,
    pub theme_dark_patch: Vec<(String, f64)>,
    pub theme_light_patch: Vec<(String, f64)>,
    #[serde(default, skip_serializing_if = "ControlStyleRegistry::is_empty")]
    pub controls: ControlStyleRegistry,
}

impl EditorControlPlane {
    /// Validates layout, toolbar, control styles, theme override, and keymap
    /// purely without mutating any global or thread-local state.
    pub fn validate(&self) -> Result<(), String> {
        self.layout.validate().map_err(|e| e.to_string())?;
        self.chrome.toolbar.validate()?;
        self.controls.validate()?;
        theme::validate_override(&self.theme).map_err(|e| e.0)?;
        keymap::validate(&self.keymap)?;
        Ok(())
    }

    /// Captures a full atomic UI snapshot (layout, chrome, theme, keymap, controls,
    /// tools, workspaces).
    pub fn capture_ui_snapshot(&self) -> UiSnapshot {
        let theme_dark_patch = self.theme.to_patch(Scheme::Dark).unwrap_or_default();
        let theme_light_patch = self.theme.to_patch(Scheme::Light).unwrap_or_default();
        UiSnapshot {
            control_plane: self.clone(),
            theme_dark_patch,
            theme_light_patch,
            controls: self.controls.clone(),
        }
    }

    /// Restores a [`UiSnapshot`] purely as a value (layout, theme, keymap, and
    /// control styles) without mutating global state.
    pub fn restore_ui_snapshot(&mut self, snapshot: &UiSnapshot) -> Result<(), String> {
        snapshot.control_plane.validate()?;
        snapshot.controls.validate()?;
        let restored_controls = if !snapshot.controls.is_empty() {
            snapshot.controls.clone()
        } else {
            snapshot.control_plane.controls.clone()
        };
        *self = snapshot.control_plane.clone();
        self.controls = restored_controls;
        Ok(())
    }

    /// Exports the full layout spec plus floating panels and maximized state.
    pub fn layout_spec(&self) -> Value {
        let mut spec = self.layout.to_full_spec();
        if let Some(obj) = spec.as_object_mut() {
            obj.insert(
                "floating_panels".into(),
                serde_json::to_value(&self.chrome.floating_panels).unwrap_or(json!({})),
            );
            obj.insert(
                "maximized_panel".into(),
                serde_json::to_value(&self.maximized_panel).unwrap_or(Value::Null),
            );
        }
        spec
    }

    /// A destination's own placements win. Only carry open extension tabs,
    /// never built-ins, workspace-local sections or in-progress build slots.
    pub fn carry_panels(&mut self, previous: &Self) {
        self.carry_panels_except(previous, &Default::default());
    }

    pub fn carry_panels_except(&mut self, previous: &Self, retiring: &std::collections::BTreeSet<String>) {
        self.close_extension_panels = previous.close_extension_panels;
        if self.close_extension_panels {
            return;
        }
        let local = workspace::generated(&previous.get_workspace(&previous.active_workspace_id).unwrap_or_default());
        let record = self.get_workspace(&self.active_workspace_id).unwrap_or_default();
        let dismissed = workspace::dismissed_panels(&record);
        let next = &mut self.layout;
        let eligible = |id: &str| {
            !retiring.contains(id) && !PANELS.contains(&id) && id != "settings" && !id.starts_with("panel-build-")
                && !local.iter().any(|(key, _)| key == id) && !dismissed.contains(id)
        };
        // A replacement layout may explicitly dock a previously floating panel.
        self.chrome.floating_panels.retain(|id, _| !eligible(id) || next.find(id).is_none());
        for (id, rect) in &previous.chrome.floating_panels {
            if rect.visible && eligible(id) && next.find(id).is_none() {
                self.chrome.floating_panels.entry(id.clone()).or_insert_with(|| rect.clone());
            }
        }
        for dock in &previous.layout.docks {
            for group in &dock.groups {
                for id in &group.tabs {
                    if !eligible(id) || next.find(id).is_some() || self.chrome.floating_panels.contains_key(id) {
                        continue;
                    }
                    // Prefer the old tab group, then the same dock, then a
                    // familiar side panel. Leave the destination's selection intact.
                    let target = group.tabs.iter().find_map(|tab| next.find(tab))
                        .or_else(|| next.docks.iter().enumerate().find_map(|(d, dest)| {
                            if dest.id != dock.id { return None; }
                            dest.groups.iter().position(|g| crate::layout::stacks(g.active()))
                                .map(|g| (d, g, 0))
                        }))
                        .or_else(|| next.find("inspector")).or_else(|| next.find("assets"));
                    if let Some((d, g, _)) = target {
                        let mut candidate = next.clone();
                        candidate.docks[d].groups[g].tabs.push(id.clone());
                        if candidate.validate().is_ok() {
                            *next = candidate;
                            continue;
                        }
                    }
                    let panels = Panels::new(vec![(id.clone(), crate::layout::readable_title(id))]);
                    let _ = next.restore_panel(id, &panels);
                }
            }
        }
    }

    /// Applies a full or partial layout spec atomically, syncing the active workspace record.
    pub fn apply_layout_spec(&mut self, spec: &Value) -> Result<(), String> {
        let snap = self.capture_ui_snapshot();
        let mut next_layout = self.layout.clone();
        next_layout.apply_full_spec(spec)?;
        if let Some(fp) = spec
            .get("floating_panels")
            .or_else(|| spec.get("floatingPanels"))
        {
            let parsed: BTreeMap<String, FloatingPanelRect> = serde_json::from_value(fp.clone())
                .map_err(|e| format!("Invalid floating_panels: {e}"))?;
            for (id, rect) in &parsed {
                validate_floating_target(id, rect)?;
            }
            self.chrome.floating_panels = parsed;
        }
        if let Some(max_val) = spec
            .get("maximized_panel")
            .or_else(|| spec.get("maximizedPanel"))
        {
            self.maximized_panel = if max_val.is_null() {
                None
            } else {
                let p = max_val
                    .as_str()
                    .ok_or_else(|| "maximized_panel must be a string or null".to_owned())?;
                if next_layout.find(p).is_none() {
                    return Err(format!("Cannot maximize panel not in layout: {p}"));
                }
                Some(p.to_owned())
            };
        }
        self.layout = next_layout;
        self.active_workspace_id = self.layout.workspace.clone();
        self.sync_active_record();
        if let Err(e) = self.layout.validate() {
            let _ = self.restore_ui_snapshot(&snap);
            return Err(e.to_string());
        }
        Ok(())
    }

    /// Pops out `panel_id` from its dock into a floating panel at `rect`.
    /// `"viewer"` and `"settings"` are protected.
    pub fn popout_panel(
        &mut self,
        panel_id: &str,
        rect: FloatingPanelRect,
    ) -> Result<FloatingPanelRect, String> {
        validate_floating_target(panel_id, &rect)?;
        let mut next_layout = self.layout.clone();
        if next_layout.find(panel_id).is_some() {
            next_layout
                .close_panel(panel_id)
                .map_err(|e| e.to_string())?;
        } else if !PANELS.contains(&panel_id)
            && !self.chrome.floating_panels.contains_key(panel_id)
        {
            return Err(format!("Unknown panel: {panel_id}"));
        }
        let stored = FloatingPanelRect {
            visible: true,
            ..rect
        };
        self.layout = next_layout;
        if self.maximized_panel.as_deref() == Some(panel_id) {
            self.maximized_panel = None;
        }
        self.chrome
            .floating_panels
            .insert(panel_id.to_owned(), stored.clone());
        self.sync_active_record();
        Ok(stored)
    }

    /// Docks a floating (or closed/existing) panel into `dock_id` (`"left"`, `"right"`,
    /// `"bottom"`, `"top"`).
    pub fn dock_floating(&mut self, panel_id: &str, dock_id: &str) -> Result<(), String> {
        if panel_id.eq_ignore_ascii_case("settings") {
            return Err("settings panel is protected".into());
        }
        if !matches!(dock_id, "left" | "right" | "bottom" | "top") {
            return Err(format!("Unknown dock: {dock_id}"));
        }
        let was_floating = self.chrome.floating_panels.remove(panel_id);
        let mut next_layout = self.layout.clone();
        if next_layout.find(panel_id).is_some() {
            let edge = match dock_id {
                "left" => crate::layout::Edge::Left,
                "right" => crate::layout::Edge::Right,
                "top" => crate::layout::Edge::Top,
                _ => crate::layout::Edge::Bottom,
            };
            next_layout
                .move_panel_to(panel_id, DropTarget::Edge(edge))
                .map_err(|e| e.to_string())?;
        } else {
            if was_floating.is_none() && !PANELS.contains(&panel_id) {
                return Err(format!("Panel is not floating or known: {panel_id}"));
            }
            let panels = Panels::default();
            if PANELS.contains(&panel_id) {
                next_layout
                    .show_panel(panel_id, &panels)
                    .map_err(|e| e.to_string())?;
                let edge = match dock_id {
                    "left" => crate::layout::Edge::Left,
                    "right" => crate::layout::Edge::Right,
                    "top" => crate::layout::Edge::Top,
                    _ => crate::layout::Edge::Bottom,
                };
                next_layout
                    .move_panel_to(panel_id, DropTarget::Edge(edge))
                    .map_err(|e| e.to_string())?;
            } else {
                let group = Group {
                    tabs: vec![panel_id.to_owned()],
                    active: 0,
                    size: None,
                    collapsed: false,
                };
                if let Some(d) = next_layout.docks.iter_mut().find(|d| d.id == dock_id) {
                    d.groups.push(group);
                    d.collapsed = false;
                } else {
                    next_layout.docks.push(Dock {
                        id: dock_id.to_owned(),
                        size: Some(pm_design::workspace::DEFAULT_RIGHT),
                        groups: vec![group],
                        collapsed: false,
                    });
                }
                next_layout.validate().map_err(|e| e.to_string())?;
            }
        }
        self.layout = next_layout;
        self.sync_active_record();
        Ok(())
    }

    /// Maximizes `panel` (or restores normal layout when `None`).
    pub fn maximize_panel(&mut self, panel: Option<&str>) -> Result<(), String> {
        if let Some(id) = panel
            && self.layout.find(id).is_none()
        {
            return Err(format!("Panel {id} is not open in any dock"));
        }
        self.maximized_panel = panel.map(str::to_owned);
        Ok(())
    }


    /// Lists all available workspaces with summary flags.
    pub fn list_workspaces(&self) -> Vec<WorkspaceSummary> {
        self.workspaces
            .iter()
            .filter(|r| workspace::usable(r))
            .map(|r| {
                let id = workspace::record_id(r).unwrap_or_default().to_owned();
                WorkspaceSummary {
                    active: id == self.active_workspace_id,
                    id,
                    name: workspace::record_name(r).to_owned(),
                    builtin: workspace::is_builtin(r),
                    scope: r
                        .get("scope")
                        .and_then(Value::as_str)
                        .unwrap_or("global")
                        .to_owned(),
                }
            })
            .collect()
    }

    /// Gets a workspace record by `id`, falling back to built-in and named presets.
    pub fn get_workspace(&self, id: &str) -> Option<Value> {
        self.workspaces
            .iter()
            .find(|r| workspace::record_id(r) == Some(id))
            .cloned()
            .or_else(|| workspace::preset(id))
            .or_else(|| workspace::named_preset_record(id))
    }

    /// Activates workspace `id` (or built-in preset if not yet stored).
    pub fn activate_workspace(&mut self, id: &str) -> Result<Value, String> {
        let mut record = self
            .get_workspace(id)
            .ok_or_else(|| format!("Unknown workspace: {id}"))?;
        if !workspace::usable(&record) {
            return Err(format!("Workspace {id} has no usable docks"));
        }
        let previous = self.clone();
        let resolved_id = workspace::record_id(&record).unwrap_or(id).to_owned();
        if let Some(mod_val) = record.get("interfaceMod").filter(|v| !v.is_null()) {
            let bundle: crate::interface_mod::PersistedInterfaceMod =
                serde_json::from_value(mod_val.clone())
                    .map_err(|e| format!("Invalid interfaceMod: {e}"))?;
            bundle.validate()?;
            let snap = self.capture_ui_snapshot();
            if let Err(err) = self.apply_interface_mod_bundle(&bundle) {
                let _ = self.restore_ui_snapshot(&snap);
                return Err(err);
            }
            carry_timeline_chrome(&mut record, &bundle.chrome.timeline);
            if self.chrome.floating_panels.is_empty() {
                self.chrome.floating_panels = workspace::floating_panels(&record);
            }
        } else {
            // Leaving a page whose mod set the keys: Powermove's own keys
            // come back with Powermove's own interface.
            let leaving_mod = self
                .get_workspace(&self.active_workspace_id.clone())
                .is_some_and(|r| r.get("interfaceMod").is_some_and(|m| !m.is_null()));
            if leaving_mod {
                self.keymap = keymap::Keymap::default();
            }
            self.theme = ThemeOverride::default();
            self.controls = ControlStyleRegistry::default();
            self.chrome = EditorChromeState {
                floating_panels: workspace::floating_panels(&record),
                ..EditorChromeState::default()
            };
        }
        if let Some(timeline) = record.pointer("/chrome/timeline") {
            self.chrome.timeline.apply_patch(timeline);
        }
        self.write_workspace_timeline(&mut record);
        self.upsert_record(record.clone());
        self.layout = workspace::layout(&record);
        self.active_workspace_id = resolved_id;
        self.carry_panels(&previous);
        record = workspace::write(&self.layout, &record);
        workspace::write_floating_panels(&mut record, &self.chrome.floating_panels);
        self.upsert_record(record.clone());
        self.maximized_panel = None;
        Ok(record)
    }

    fn apply_interface_mod_bundle(
        &mut self,
        bundle: &crate::interface_mod::PersistedInterfaceMod,
    ) -> Result<(), String> {
        bundle.validate()?;
        if let Some(theme_override) = &bundle.theme {
            theme::validate_override(theme_override).map_err(|e| e.0)?;
            self.theme = theme_override.clone();
        }
        if let Some(km_val) = &bundle.keymap {
            let km = keymap::parse(km_val)?;
            self.keymap = km;
        }
        self.chrome = bundle.chrome.clone();
        self.controls = bundle.controls.clone();
        Ok(())
    }

    /// Creates a new workspace record (optionally with `layout`), stores it,
    /// and returns the created record.
    pub fn create_workspace(
        &mut self,
        name: &str,
        layout: Option<Layout>,
    ) -> Result<Value, String> {
        let validated_name = crate::layout::layout_name(name).map_err(|e| e.to_string())?;
        let taken: Vec<String> = self
            .workspaces
            .iter()
            .map(|r| workspace::record_name(r).to_owned())
            .collect();
        let unique_name = workspace::free_name(&validated_name, &taken);
        let id = workspace::new_id();
        let mut l = layout.unwrap_or_else(|| self.layout.clone());
        l.workspace = id.clone();
        l.validate().map_err(|e| e.to_string())?;
        let base = json!({
            "schemaVersion": 1,
            "id": id,
            "name": unique_name,
            "builtin": false,
            "scope": "global",
            "projectId": Value::Null,
            "layout": {"docks": []},
        });
        let mut record = workspace::write(&l, &base);
        workspace::write_floating_panels(&mut record, &self.chrome.floating_panels);
        // A workspace made from a customised interface keeps its look:
        // activating it puts that look on, where a workspace with no look
        // of its own resets to stock (an agent's mash made then saved as a
        // workspace stays on when it switches to it).
        self.capture_interface(&mut record)?;
        self.upsert_record(record.clone());
        Ok(record)
    }

    /// Puts the interface as it is now (theme, keys, chrome, control styles)
    /// on `record`, so activating the workspace puts it back on; a stock
    /// interface leaves the record with no look of its own.
    fn capture_interface(&self, record: &mut Value) -> Result<(), String> {
        let current = crate::interface_mod::PersistedInterfaceMod::from_control_plane(self);
        let stock = current.theme.is_none()
            && current.keymap.is_none()
            && current.controls == ControlStyleRegistry::default()
            && current.chrome == EditorChromeState {
                floating_panels: current.chrome.floating_panels.clone(),
                ..EditorChromeState::default()
            };
        if stock {
            if let Some(map) = record.as_object_mut() {
                map.remove("interfaceMod");
            }
        } else {
            record["interfaceMod"] = serde_json::to_value(&current).map_err(|e| e.to_string())?;
            carry_timeline_chrome(record, &current.chrome.timeline);
        }
        Ok(())
    }

    /// A page that already carries an interface of its own (a mash's page,
    /// captured with `captureInterface`) takes the interface as it is now,
    /// so a later change on that page (taller tracks, a key) is still there
    /// when the person comes back to it. Built-in workspaces never change.
    /// Answers whether the active page took it.
    pub fn recapture_active_page(&mut self) -> bool {
        let Some(mut record) = self.get_workspace(&self.active_workspace_id.clone()) else {
            return false;
        };
        if record.get("builtin").and_then(Value::as_bool) == Some(true)
            || record.get("interfaceMod").is_none_or(Value::is_null)
        {
            return false;
        }
        let before = record.clone();
        if self.capture_interface(&mut record).is_err() || record == before {
            return false;
        }
        self.upsert_record(record);
        true
    }

    /// Updates an existing workspace record's `name` or `layout` fields, and
    /// with `captureInterface: true` puts the interface as it is now on it
    /// (a mash's pages, made before the page bar that switches between
    /// them, all keep the mash).
    pub fn update_workspace(&mut self, id: &str, patch: &Value) -> Result<Value, String> {
        let mut record = self
            .get_workspace(id)
            .ok_or_else(|| format!("Unknown workspace: {id}"))?;
        if patch.get("captureInterface").and_then(Value::as_bool) == Some(true) {
            if record.get("builtin").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "{} is built in and keeps Powermove's interface: create a workspace for the page",
                    workspace::record_name(&record)
                ));
            }
            self.capture_interface(&mut record)?;
        }
        if let Some(name) = patch.get("name").and_then(Value::as_str) {
            let valid = crate::layout::layout_name(name).map_err(|e| e.to_string())?;
            record["name"] = json!(valid);
        }
        if let Some(starters) = patch.get("agentStarters") {
            if record.get("builtin").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "{} is built in and keeps Powermove's Agent suggestions: create a workspace for the page",
                    workspace::record_name(&record)
                ));
            }
            match agent_starters(starters)? {
                Some(starters) => record["agentStarters"] = starters,
                None => {
                    if let Some(map) = record.as_object_mut() {
                        map.remove("agentStarters");
                    }
                }
            }
        }
        if patch.get("layout").is_some() {
            let mut l = workspace::layout(&record);
            l.apply_full_spec(&patch["layout"])?;
            record = workspace::write(&l, &record);
        }
        if !workspace::usable(&record) {
            return Err("Updated workspace has no usable docks".into());
        }
        self.upsert_record(record.clone());
        if self.active_workspace_id == id {
            self.layout = workspace::layout(&record);
        }
        Ok(record)
    }

    /// Renames workspace `id` to `new_name`.
    pub fn rename_workspace(&mut self, id: &str, new_name: &str) -> Result<Value, String> {
        let valid = crate::layout::layout_name(new_name).map_err(|e| e.to_string())?;
        let mut record = self
            .get_workspace(id)
            .ok_or_else(|| format!("Unknown workspace: {id}"))?;
        record["name"] = json!(valid);
        self.upsert_record(record.clone());
        Ok(record)
    }

    /// Duplicates workspace `id` (optionally named `new_name`).
    pub fn duplicate_workspace(
        &mut self,
        id: &str,
        new_name: Option<&str>,
    ) -> Result<Value, String> {
        let src = self
            .get_workspace(id)
            .ok_or_else(|| format!("Unknown workspace: {id}"))?;
        let taken: Vec<String> = self
            .workspaces
            .iter()
            .map(|r| workspace::record_name(r).to_owned())
            .collect();
        let wanted = match new_name {
            Some(n) => crate::layout::layout_name(n).map_err(|e| e.to_string())?,
            None => workspace::save_name(workspace::record_name(&src), &taken),
        };
        let unique = workspace::free_name(&wanted, &taken);
        let new_id = workspace::new_id();
        let mut copy = src;
        copy["id"] = json!(new_id);
        copy["name"] = json!(unique);
        copy["builtin"] = json!(false);
        copy["scope"] = json!("global");
        copy["projectId"] = Value::Null;
        self.upsert_record(copy.clone());
        Ok(copy)
    }

    /// Deletes a non-built-in workspace `id`. Built-in presets are protected.
    pub fn delete_workspace(&mut self, id: &str) -> Result<(), String> {
        let record = self
            .get_workspace(id)
            .ok_or_else(|| format!("Unknown workspace: {id}"))?;
        if workspace::is_builtin(&record) {
            return Err("Built-in workspaces cannot be deleted".into());
        }
        self.workspaces
            .retain(|r| workspace::record_id(r) != Some(id));
        if !self.workspace_trash.iter().any(|t| t == id) {
            self.workspace_trash.push(id.to_owned());
        }
        if self.active_workspace_id == id {
            let _ = self.activate_workspace(workspace::FALLBACK);
        }
        Ok(())
    }

    /// Resets workspace `id` to its shipped built-in definition (or fallback).
    pub fn reset_workspace(&mut self, id: &str) -> Result<Value, String> {
        let shipped = workspace::preset(id)
            .or_else(|| workspace::named_preset_record(id))
            .ok_or_else(|| format!("Workspace {id} is not a built-in preset"))?;
        self.upsert_record(shipped.clone());
        if self.active_workspace_id == id {
            self.layout = workspace::layout(&shipped);
            self.chrome.floating_panels.clear();
            self.maximized_panel = None;
        }
        Ok(shipped)
    }

    /// Exports workspace `id` (or the active workspace when `None`) as JSON.
    /// Exporting the active workspace embeds `"interfaceMod"` (`version`,
    /// `theme`, `chrome`, `controls`, `keymap`) alongside layout & floating panels.
    pub fn export_workspace_json(&self, id: Option<&str>) -> Result<Value, String> {
        let target = id.unwrap_or(&self.active_workspace_id);
        let record = self
            .get_workspace(target)
            .or_else(|| workspace::preset(target))
            .or_else(|| workspace::named_preset_record(target))
            .ok_or_else(|| format!("Unknown workspace: {target}"))?;
        if target == self.active_workspace_id {
            let mut out = workspace::write(&self.layout, &record);
            workspace::write_floating_panels(&mut out, &self.chrome.floating_panels);
            let bundle = crate::interface_mod::PersistedInterfaceMod::for_export(self);
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "interfaceMod".into(),
                    serde_json::to_value(&bundle).map_err(|e| e.to_string())?,
                );
            }
            Ok(out)
        } else {
            Ok(record)
        }
    }

    /// Imports a workspace definition JSON, optionally activating it immediately.
    /// Remains backwards-compatible with legacy layout-only workspace JSON; when
    /// `"interfaceMod"` is present, validates and preserves it on the record and
    /// applies its `theme`, `chrome`, `controls`, and `keymap` on activation.
    pub fn import_workspace_json(
        &mut self,
        value: &Value,
        activate: bool,
    ) -> Result<Value, String> {
        let text = value.to_string();
        let mut parsed = workspace::check_definition(&text)?;
        if let Some(mod_val) = parsed.get("interfaceMod").filter(|v| !v.is_null()) {
            let bundle: crate::interface_mod::PersistedInterfaceMod =
                serde_json::from_value(mod_val.clone())
                    .map_err(|e| format!("Invalid interfaceMod: {e}"))?;
            bundle.validate()?;
            parsed["interfaceMod"] = serde_json::to_value(&bundle).map_err(|e| e.to_string())?;
        }
        let raw_id = workspace::record_id(&parsed).map(str::to_owned);
        let id = match raw_id {
            Some(id) if !workspace::preset(&id).is_some_and(|_| workspace::is_builtin(&parsed)) => {
                id
            }
            _ => workspace::new_id(),
        };
        parsed["id"] = json!(id);
        parsed["builtin"] = json!(false);
        if parsed.get("name").and_then(Value::as_str).is_none() {
            parsed["name"] = json!("Imported Workspace");
        }
        let layout = workspace::layout(&parsed);
        layout.validate().map_err(|e| e.to_string())?;
        let written = workspace::write(&layout, &parsed);
        self.upsert_record(written.clone());
        if activate {
            self.activate_workspace(&id)?;
        }
        Ok(written)
    }

    /// Puts on an editor preset's theme, control styles, panel headers,
    /// toolbar and timeline. The caller restores its snapshot on an error.
    fn wear_preset(&mut self, id: &str) -> Result<(), String> {
        let theme =
            ThemeOverride::preset(id).ok_or_else(|| format!("Unknown editor preset: {id}"))?;
        theme::validate_override(&theme).map_err(|e| e.0)?;
        self.theme = theme;
        self.controls = ControlStyleRegistry::default();
        self.controls.apply_preset(id)?;
        self.chrome.panel_headers = presets::section(id, "headers").unwrap_or_default();
        self.chrome.set_toolbar(presets::section(id, "toolbar").unwrap_or(ToolbarOverride {
            hide_extension_items: Some(true),
            ..ToolbarOverride::default()
        }))?;
        self.chrome.status_bar = StatusBarOverride::default();
        self.chrome.timeline = presets::section(id, "timeline").unwrap_or_default();
        Ok(())
    }

    /// Puts on a whole editor preset by id or short name, or `powermove`: its
    /// layout, look and keys, all of it or none.
    pub fn apply_named_preset(&mut self, preset_id: &str) -> Result<(), String> {
        let preset_id = presets::canonical(preset_id);
        let snap = self.capture_ui_snapshot();
        let result = (|| -> Result<(), String> {
            self.wear_preset(preset_id)?;
            self.keymap = keymap::from_preset(preset_id)?;
            self.layout = presets::section(preset_id, "layout")
                .unwrap_or_else(|| Layout::preset(workspace::FALLBACK));
            self.layout.validate().map_err(|e| e.to_string())?;
            self.maximized_panel = None;
            self.chrome.floating_panels.clear();
            self.active_workspace_id = self.layout.workspace.clone();
            self.carry_panels(&snap.control_plane);
            if let Some(mut record) = workspace::named_preset_record(preset_id) {
                self.write_workspace_timeline(&mut record);
                self.upsert_record(record);
            }
            self.sync_active_record();
            Ok(())
        })();
        if let Err(err) = result {
            let _ = self.restore_ui_snapshot(&snap);
            return Err(err);
        }
        Ok(())
    }


    pub fn set_theme_mode(&mut self, mode: Option<&str>) -> Result<(), String> {
        let mut next = self.theme.clone();
        next.set_mode(mode).map_err(|e| e.0)?;
        theme::validate_override(&next).map_err(|e| e.0)?;
        self.theme = next;
        Ok(())
    }

    pub fn patch_theme_tokens<K, V>(
        &mut self,
        scheme: Option<Scheme>,
        entries: impl IntoIterator<Item = (K, V)>,
    ) -> Result<(), String>
    where
        K: Into<String>,
        V: Into<String>,
    {
        let mut next = self.theme.clone();
        next.patch_tokens(scheme, entries).map_err(|e| e.0)?;
        theme::validate_override(&next).map_err(|e| e.0)?;
        self.theme = next;
        Ok(())
    }

    pub fn patch_theme_numeric<'a>(
        &mut self,
        scheme: Option<Scheme>,
        entries: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<(), String> {
        let mut next = self.theme.clone();
        next.patch_numeric(scheme, entries).map_err(|e| e.0)?;
        theme::validate_override(&next).map_err(|e| e.0)?;
        self.theme = next;
        Ok(())
    }

    pub fn set_theme_custom_css(&mut self, css: Option<String>) {
        self.theme.set_custom_css(css);
    }

    pub fn reset_theme(&mut self, keys: Option<&[String]>) {
        self.theme.reset_tokens(keys);
    }

    pub fn theme_schema(
        &self,
        scheme: Scheme,
        accessibility: Accessibility,
    ) -> Result<Vec<TokenSchemaEntry>, String> {
        self.theme.schema(scheme, accessibility).map_err(|e| e.0)
    }


    pub fn apply_keymap_preset(&mut self, id: &str) -> Result<Keymap, String> {
        let km = keymap::from_preset(id)?;
        self.keymap = km.clone();
        Ok(km)
    }

    pub fn bind_key(
        &mut self,
        command: &str,
        keys: &[String],
        args: Vec<Value>,
    ) -> Result<Keymap, String> {
        self.keymap.bind(command, keys, args)
    }

    pub fn unbind_key(&mut self, command: &str, keys: &[String]) -> Result<Keymap, String> {
        self.keymap.unbind(command, keys)
    }

    pub fn keymap_conflicts(&self) -> Vec<Clash> {
        keymap::conflicts(&keymap::effective(&self.keymap))
    }

    pub fn export_keymap_json(&self) -> Value {
        keymap::to_value(&self.keymap)
    }

    pub fn import_keymap_json(&mut self, value: &Value) -> Result<Keymap, String> {
        let km = keymap::parse(value)?;
        self.keymap = km.clone();
        Ok(km)
    }


    /// Returns the full truthful inventory of stylable controls, protected
    /// surfaces, and valid target/component namespaces.
    pub fn controls_inventory(&self) -> Value {
        serde_json::to_value(ControlInventory::catalog()).unwrap_or(Value::Null)
    }

    /// Returns either the full [`ControlStyleRegistry`] state (`None`) or the
    /// resolved style, raw override, protection status, and mounted component
    /// for a specific `target` (`Some`).
    pub fn controls_get(&self, target: Option<&str>) -> Value {
        match target {
            None => json!({
                "isEmpty": self.controls.is_empty(),
                "global": self.controls.global,
                "classes": self.controls.classes,
                "surfaces": self.controls.surfaces,
                "controls": self.controls.controls,
                "components": self.controls.components,
            }),
            Some(raw_target) => {
                let target = raw_target.trim();
                let protected_reason = is_protected_ui_target(target);
                let scheme = self.theme.effective_scheme(Scheme::Dark);
                let tokens = self
                    .theme
                    .resolve(scheme, Accessibility::default())
                    .unwrap_or_else(|_| Tokens::new(scheme, Accessibility::default()));
                let (class, surface, id) = infer_target_triple(target);
                let resolved = self.controls.resolve(&tokens, &class, &surface, &id);
                let raw_override = if target == "global" {
                    (!self.controls.global.is_empty()).then_some(&self.controls.global)
                } else if let Some(cls) = target.strip_prefix("class:") {
                    self.controls.classes.get(cls)
                } else if let Some(surf) = target.strip_prefix("surface:") {
                    self.controls.surfaces.get(surf)
                } else {
                    self.controls.controls.get(target)
                };
                let component = self.controls.components.get(target);
                json!({
                    "target": target,
                    "protected": protected_reason.is_some(),
                    "protectedReason": protected_reason,
                    "resolved": resolved,
                    "override": raw_override,
                    "component": component,
                })
            }
        }
    }

    /// Validates and applies a partial [`ControlStyle`] JSON patch onto `target`.
    pub fn controls_set(&mut self, target: &str, style: &Value) -> Result<Value, String> {
        if let Some(reason) = is_protected_ui_target(target) {
            return Err(reason.to_owned());
        }
        let parsed = ControlStyle::from_json_value(style)?;
        let mut next = self.controls.clone();
        next.set(target, parsed)?;
        self.controls = next;
        Ok(self.controls_get(Some(target)))
    }

    /// Atomically validates and applies a JSON object map of `{ target: stylePatch }`.
    pub fn controls_set_many(&mut self, map: &Value) -> Result<Value, String> {
        let obj = map
            .as_object()
            .ok_or_else(|| "controls.setMany requires a JSON object mapping target -> style".to_owned())?;
        let mut entries = BTreeMap::new();
        for (target, style_val) in obj {
            if let Some(reason) = is_protected_ui_target(target) {
                return Err(reason.to_owned());
            }
            let parsed = ControlStyle::from_json_value(style_val)?;
            entries.insert(target.clone(), parsed);
        }
        self.controls.set_many(&entries)?;
        Ok(self.controls_get(None))
    }

    /// Applies a control style preset (`"default"`, `"after-effects"`,
    /// `"flat-square"`, `"liquid-glass"`, `"davinci-resolve"`, `"premiere-pro"`,
    /// `"blender"`, or `"capcut"`).
    pub fn controls_preset(&mut self, name: &str) -> Result<Value, String> {
        self.controls.apply_preset(name)?;
        Ok(json!({
            "preset": name,
            "registry": self.controls_get(None),
        }))
    }

    /// Validates and mounts a sanctioned [`UiComponentSpec`] JSON tree onto `target`.
    pub fn controls_mount(
        &mut self,
        target: &str,
        spec: &Value,
        mode: Option<&str>,
    ) -> Result<Value, String> {
        if let Some(reason) = is_protected_ui_target(target) {
            return Err(reason.to_owned());
        }
        let mount_mode = match mode {
            Some(m) => UiMountMode::parse(m)?,
            None => UiMountMode::default(),
        };
        let parsed_spec: UiComponentSpec = serde_json::from_value(spec.clone())
            .map_err(|e| format!("Invalid UiComponentSpec: {e}"))?;
        let mut next = self.controls.clone();
        next.mount(target, mount_mode, parsed_spec)?;
        self.controls = next;
        Ok(self.controls_get(Some(target)))
    }

    /// Unmounts any component bound to `target`.
    pub fn controls_unmount(&mut self, target: &str) -> Result<Value, String> {
        let removed = self.controls.unmount(target)?;
        Ok(json!({
            "target": target.trim(),
            "removed": removed,
        }))
    }

    /// Resets a specific control style / mount target (`Some`) or all control
    /// overrides (`None`).
    pub fn controls_reset(&mut self, target: Option<&str>) -> Result<Value, String> {
        self.controls.reset(target)?;
        Ok(self.controls_get(target))
    }

    fn upsert_record(&mut self, record: Value) {
        let id = workspace::record_id(&record).map(str::to_owned);
        if let Some(id) = id {
            self.workspace_trash.retain(|t| t != &id);
            if let Some(slot) = self
                .workspaces
                .iter_mut()
                .find(|r| workspace::record_id(r) == Some(id.as_str()))
            {
                *slot = record;
            } else {
                self.workspaces.push(record);
            }
        }
    }

    // Workspace changes commit the full record atomically. Do not rely on a
    // second timeline-only write arriving after the new layout is activated.
    fn write_workspace_timeline(&self, record: &mut Value) {
        if !self.chrome.timeline.is_empty() {
            if !record["chrome"].is_object() {
                record["chrome"] = json!({});
            }
            record["chrome"]["timeline"] = self.chrome.timeline.to_camel_json();
        }
    }

    fn sync_active_record(&mut self) {
        let id = self.active_workspace_id.clone();
        let base = self
            .get_workspace(&id)
            .or_else(|| workspace::named_preset_record(&id))
            .unwrap_or_else(|| {
                json!({
                    "schemaVersion": 1,
                    "id": id,
                    "name": id,
                    "builtin": false,
                    "scope": "global",
                    "projectId": Value::Null,
                    "layout": {"docks": []},
                })
            });
        let mut updated = workspace::write(&self.layout, &base);
        workspace::write_floating_panels(&mut updated, &self.chrome.floating_panels);
        self.upsert_record(updated);
    }
}

fn infer_target_triple(target: &str) -> (String, String, String) {
    if target == "global" {
        return (String::new(), String::new(), String::new());
    }
    if let Some(cls) = target.strip_prefix("class:") {
        return (cls.to_owned(), String::new(), String::new());
    }
    if let Some(surf) = target.strip_prefix("surface:") {
        return (String::new(), surf.to_owned(), String::new());
    }
    let catalog = ControlInventory::catalog();
    if let Some(entry) = catalog.controls.iter().find(|c| c.id == target) {
        return (entry.class.clone(), entry.surface.clone(), entry.id.clone());
    }
    let surface = if target.starts_with("toolbar.") {
        "toolbar"
    } else if target.starts_with("statusBar.") {
        "statusBar"
    } else if target.starts_with("panelHeader.") {
        "panelHeader"
    } else if target.starts_with("floating.") {
        "floating"
    } else if target.starts_with("webkit.") {
        "webkit"
    } else if target.starts_with("timeline:") {
        "timeline"
    } else if target.starts_with("chrome.") {
        "panel"
    } else {
        ""
    };
    (String::new(), surface.to_owned(), target.to_owned())
}

fn validate_floating_target(panel_id: &str, rect: &FloatingPanelRect) -> Result<(), String> {
    if panel_id.trim().is_empty() {
        return Err("Floating panel id cannot be empty".into());
    }
    if panel_id == VIEWER {
        return Err("The viewer cannot be popped out into a floating window".into());
    }
    if panel_id.eq_ignore_ascii_case("settings") || is_protected_ui_target(panel_id).is_some() {
        return Err("settings panel is protected".into());
    }
    if !(rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.width > 0.
        && rect.height.is_finite()
        && rect.height > 0.)
    {
        return Err("Floating panel rect needs finite coordinates and positive dimensions".into());
    }
    Ok(())
}

/// A page's own Agent suggestions: up to three `{ label, prompt }`, a short
/// label (at most 28 characters, it is a button) and the prompt it sends.
/// `null` or `[]` gives the page Powermove's own suggestions back.
fn agent_starters(value: &Value) -> Result<Option<Value>, String> {
    let shape = "agentStarters is up to three { label, prompt }: a label of at most 28 characters and the prompt it sends";
    if value.is_null() {
        return Ok(None);
    }
    let list = value.as_array().ok_or(shape)?;
    if list.is_empty() {
        return Ok(None);
    }
    if list.len() > 3 {
        return Err(shape.into());
    }
    let mut out = vec![];
    for item in list {
        let label = item.get("label").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let prompt = item.get("prompt").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if label.is_empty() || prompt.is_empty() || label.chars().count() > 28 || prompt.chars().count() > 600 {
            return Err(shape.into());
        }
        out.push(json!([label, prompt]));
    }
    Ok(Some(Value::Array(out)))
}

/// Settings and its descendants are reserved for Powermove.
pub fn is_protected_surface(id: &str) -> bool {
    id.eq_ignore_ascii_case("settings")
        || ["settings.", "settings:", "panel:settings"]
            .iter()
            .any(|prefix| {
                id.get(..prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            })
}

fn ensure_mutable_panel(panel_id: &str) -> Result<&str, String> {
    if is_protected_surface(panel_id) {
        return Err(format!("Panel \"{panel_id}\" is protected and cannot be modified"));
    }
    Ok(panel_id)
}

/// Reply shape for `theme.*` operations across the three control-plane hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeReplyShape {
    Extension,
    LiveMcp,
    HeadlessMcp,
}

fn editor_template(id: &str) -> bool {
    presets::EDITORS.contains(&presets::canonical(id.trim()))
}

// A mounted button or shortcut can dispatch a shell command later, outside
// the script. Check nested children and tab options as well as the root.
pub fn check_interface_commands(value: &Value) -> Result<(), String> {
    match value {
        Value::Array(items) => items.iter().try_for_each(check_interface_commands),
        Value::Object(fields) => {
            match value["command"].as_str().map(str::trim) {
                Some("workspace.applyPreset" | "layout.applyPreset" | "controls.preset" | "keymap.setPreset") => {
                    return Err("Use targeted layout and control edits.".into());
                }
                Some("workspace.activate" | "workspace.switch") => {
                    for key in ["commandArgs", "command_args", "args", "id", "value"] {
                        let arg = &value[key];
                        let arg = arg.as_array().and_then(|a| a.first()).unwrap_or(arg);
                        if let Some(id) = arg.as_str() {
                            check_workspace_id(id)?;
                        }
                        for field in ["id", "workspace", "preset", "mode", "name", "value"] {
                            if let Some(id) = arg[field].as_str() {
                                check_workspace_id(id)?;
                            }
                        }
                    }
                }
                _ => {}
            }
            fields.values().try_for_each(check_interface_commands)
        }
        _ => Ok(()),
    }
}

fn check_workspace_id(id: &str) -> Result<(), String> {
    if editor_template(id) {
        return Err("Use a saved workspace or build the layout with pm.layout.".into());
    }
    Ok(())
}

/// A workspace imported by an agent can carry custom bindings, but cannot
/// select a different base shortcut scheme.
fn check_workspace_import(record: &Value, current: &Keymap) -> Result<(), String> {
    if let Some(id) = workspace::record_id(record) {
        check_workspace_id(id)?;
    }
    check_interface_commands(&record["interfaceMod"])?;
    let map = &record["interfaceMod"]["keymap"];
    if !map.is_null() {
        keymap::parse(map)?;
        // As written: once read, every keymap is on Powermove's own preset.
        if map["preset"].as_str().is_some_and(|preset| preset != current.preset) {
            return Err("Workspace import cannot change the shortcut scheme.".into());
        }
    }
    Ok(())
}

/// Explicit host-visible defaults and reply-shape differences between the three
/// control-plane hosts (`Extension`, `LiveMcp`, `HeadlessMcp`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostProfile {
    pub enriched_layout: bool,
    pub popout_default: [f32; 4],
    pub popout_include_id: bool,
    pub dock_floating_default: Option<&'static str>,
    /// Moving to a dock tabs into its named (else first) group, rather than
    /// opening a group of its own at that edge.
    pub move_into_dock_group: bool,
    pub strict_close: bool,
    pub wrap_workspace_list: bool,
    pub workspace_return_id: bool,
    pub workspace_export_string: bool,
    pub workspace_delete_bool: bool,
    pub allow_editor_presets: bool,
    pub theme_shape: ThemeReplyShape,
    pub chrome_replace_overrides: bool,
    pub preserve_raw_tool_segments: bool,
    pub unwrap_keymap_collections: bool,
}

impl HostProfile {
    pub const EXTENSION: Self = Self {
        enriched_layout: false,
        popout_default: [120.0, 120.0, 320.0, 420.0],
        popout_include_id: false,
        dock_floating_default: None,
        move_into_dock_group: true,
        strict_close: true,
        wrap_workspace_list: true,
        workspace_return_id: false,
        workspace_export_string: false,
        workspace_delete_bool: false,
        allow_editor_presets: true,
        theme_shape: ThemeReplyShape::Extension,
        chrome_replace_overrides: true,
        preserve_raw_tool_segments: true,
        unwrap_keymap_collections: false,
    };

    pub const LIVE_MCP: Self = Self {
        enriched_layout: true,
        popout_default: [120.0, 120.0, 340.0, 480.0],
        popout_include_id: true,
        dock_floating_default: Some("right"),
        move_into_dock_group: false,
        strict_close: false,
        wrap_workspace_list: false,
        workspace_return_id: true,
        workspace_export_string: true,
        workspace_delete_bool: true,
        allow_editor_presets: false,
        theme_shape: ThemeReplyShape::LiveMcp,
        chrome_replace_overrides: false,
        preserve_raw_tool_segments: false,
        unwrap_keymap_collections: true,
    };

    pub const HEADLESS_MCP: Self = Self {
        enriched_layout: true,
        popout_default: [100.0, 100.0, 360.0, 520.0],
        popout_include_id: true,
        dock_floating_default: Some("right"),
        move_into_dock_group: false,
        strict_close: false,
        wrap_workspace_list: false,
        workspace_return_id: true,
        workspace_export_string: true,
        workspace_delete_bool: true,
        allow_editor_presets: false,
        theme_shape: ThemeReplyShape::HeadlessMcp,
        chrome_replace_overrides: false,
        preserve_raw_tool_segments: false,
        unwrap_keymap_collections: true,
    };
}

/// Host facts passed to [`EditorControlPlane::execute`].
#[derive(Clone, Debug)]
pub struct ExecuteContext {
    pub panels: Panels,
    pub look: crate::theme::Look,
    pub fallback_scheme: Scheme,
    pub accessibility: Accessibility,
}

impl Default for ExecuteContext {
    fn default() -> Self {
        Self {
            panels: Panels::default(),
            look: crate::theme::Look::default(),
            fallback_scheme: Scheme::Dark,
            accessibility: Accessibility::default(),
        }
    }
}

/// Pure outcome of executing a control-plane operation on [`EditorControlPlane`].
#[derive(Clone, Debug)]
pub struct ExecuteOutput {
    pub value: Value,
    pub mutated: bool,
    pub keymap_changed: bool,
    pub strings_changed: bool,
    pub timeline_chrome_changed: bool,
    /// Only the window's chrome changed (`chrome.*`): it shows at once, and
    /// never waits for a re-ink.
    pub chrome_only: bool,
}

impl ExecuteOutput {
    fn read_only(value: Value) -> Self {
        Self {
            value,
            mutated: false,
            keymap_changed: false,
            strings_changed: false,
            timeline_chrome_changed: false,
            chrome_only: false,
        }
    }

    fn chrome(value: Value) -> Self {
        Self { chrome_only: true, ..Self::mutated(value) }
    }

    fn mutated(value: Value) -> Self {
        Self {
            value,
            mutated: true,
            keymap_changed: false,
            strings_changed: false,
            timeline_chrome_changed: false,
            chrome_only: false,
        }
    }
}

fn req_str_any<'a>(args: &'a Value, keys: &[&str]) -> Result<&'a str, String> {
    for &key in keys {
        if let Some(s) = args
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(s);
        }
    }
    Err(format!("Missing required string field: {}", keys.join("/")))
}

fn parse_scheme_opt(raw: Option<&str>) -> Result<Option<Scheme>, String> {
    match raw {
        None => Ok(None),
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Ok(Some(Scheme::Dark)),
            "light" => Ok(Some(Scheme::Light)),
            other => Err(format!("Invalid theme scheme: {other}")),
        },
    }
}

fn parse_accessibility_opt(
    raw: Option<&str>,
    fallback: Accessibility,
) -> Result<Accessibility, String> {
    match raw {
        None => Ok(fallback),
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "standard" | "default" | "normal" => Ok(Accessibility {
                reduce_transparency: false,
                increase_contrast: false,
                reduce_motion: false,
            }),
            "highcontrast" | "high_contrast" | "high-contrast" => Ok(Accessibility {
                reduce_transparency: false,
                increase_contrast: true,
                reduce_motion: false,
            }),
            other => Err(format!("Invalid theme accessibility: {other}")),
        },
    }
}

fn parse_key_list_optional(args: &Value) -> Vec<String> {
    if let Some(arr) = args.get("keys").and_then(Value::as_array) {
        arr.iter()
            .filter_map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .collect()
    } else if let Some(single) = args
        .get("keys")
        .or_else(|| args.get("key"))
        .or_else(|| args.get("chord"))
        .and_then(Value::as_str)
    {
        let trimmed = single.trim();
        if trimmed.is_empty() {
            vec![]
        } else {
            vec![trimmed.to_owned()]
        }
    } else {
        vec![]
    }
}

fn parse_key_list(args: &Value) -> Result<Vec<String>, String> {
    let keys = parse_key_list_optional(args);
    if keys.is_empty() {
        return Err("Expected at least one key chord".into());
    }
    Ok(keys)
}

fn clashes_json(conflicts: &[crate::keymap::Clash]) -> Value {
    json!(
        conflicts
            .iter()
            .map(|c| {
                let cmds: Vec<Value> = c
                    .commands
                    .iter()
                    .map(|(command, args)| json!({ "command": command, "args": args }))
                    .collect();
                json!({
                    "chord": c.chord,
                    "menu": c.menu,
                    "commands": cmds,
                })
            })
            .collect::<Vec<_>>()
    )
}

impl EditorControlPlane {
    /// Returns true if `op` (with or without leading `ext.`) is handled by [`Self::execute`].
    pub fn handles_op(op: &str) -> bool {
        let op = op.strip_prefix("ext.").unwrap_or(op);
        matches!(
            op,
            "layout.get"
                | "layout.set"
                | "layout.movePanel"
                | "layout.tabWith"
                | "layout.setSizes"
                | "layout.collapse"
                | "layout.maximize"
                | "layout.open"
                | "layout.close"
                | "layout.popout"
                | "layout.dockFloating"
                | "workspace.list"
                | "workspace.get"
                | "workspace.activate"
                | "workspace.create"
                | "workspace.update"
                | "workspace.rename"
                | "workspace.duplicate"
                | "workspace.delete"
                | "workspace.reset"
                | "workspace.export"
                | "workspace.exportJson"
                | "workspace.import"
                | "workspace.importJson"
                | "workspace.applyPreset"
                | "theme.get"
                | "theme.setMode"
                | "theme.patch"
                | "theme.applyCss"
                | "theme.reset"
                | "theme.schema"
                | "chrome.get"
                | "chrome.toolbar"
                | "chrome.toolbar.get"
                | "chrome.toolbar.set"
                | "chrome.strings.get"
                | "chrome.strings.set"
                | "chrome.strings.clear"
                | "chrome.panelHeaders"
                | "chrome.panelHeaders.get"
                | "chrome.panelHeaders.set"
                | "chrome.panelHeaders.clear"
                | "chrome.statusBar"
                | "chrome.statusBar.get"
                | "chrome.statusBar.set"
                | "chrome.timeline.get"
                | "chrome.timeline.set"
                | "chrome.window.get"
                | "chrome.window.set"
                | "keymap.get"
                | "keymap.presets"
                | "keymap.setPreset"
                | "keymap.bind"
                | "keymap.unbind"
                | "keymap.conflicts"
                | "keymap.set"
                | "controls.inventory"
                | "controls.get"
                | "controls.set"
                | "controls.setMany"
                | "controls.preset"
                | "controls.mount"
                | "controls.unmount"
                | "controls.reset"
        )
    }

    /// Layout JSON with camelCase compatibility aliases (`fullWidthBottom`, `flexBases`,
    /// `floatingPanels`, `floating`, `maximizedPanel`, `maximized`).
    pub fn enriched_layout_json(&self) -> Value {
        let mut spec = self.layout_spec();
        if let Some(obj) = spec.as_object_mut() {
            obj.insert(
                "fullWidthBottom".into(),
                json!(self.layout.full_width_bottom),
            );
            if let Some(fb) = obj.get("flex_bases").cloned() {
                obj.insert("flexBases".into(), fb);
            }
            if let Some(fp) = obj.get("floating_panels").cloned() {
                obj.insert("floatingPanels".into(), fp.clone());
                obj.insert("floating".into(), fp);
            }
            if let Some(mp) = obj.get("maximized_panel").cloned() {
                obj.insert("maximizedPanel".into(), mp.clone());
                obj.insert("maximized".into(), mp);
            }
        }
        spec
    }

    fn layout_reply(&self, host: HostProfile) -> Value {
        if host.enriched_layout {
            self.enriched_layout_json()
        } else {
            self.layout_spec()
        }
    }

    fn theme_reply(&self, op: &str, ctx: &ExecuteContext, host: HostProfile) -> Result<Value, String> {
        let tokens = crate::theme::tokens_for_override(
            &ctx.look,
            &self.theme,
            ctx.fallback_scheme,
            ctx.accessibility,
        );
        match host.theme_shape {
            ThemeReplyShape::Extension => Ok(match op {
                "theme.get" => json!({
                    "mode": self.theme.mode,
                    "scheme": match tokens.scheme {
                        Scheme::Dark => "dark",
                        Scheme::Light => "light",
                    },
                    "override": self.theme,
                    "tokens": crate::theme::native_tokens(&tokens),
                }),
                "theme.setMode" => json!({
                    "mode": self.theme.mode,
                    "tokens": crate::theme::native_tokens(&tokens),
                }),
                "theme.applyCss" => json!({
                    "customCss": self.theme.custom_css,
                }),
                _ => json!({
                    "override": self.theme,
                    "tokens": crate::theme::native_tokens(&tokens),
                }),
            }),
            ThemeReplyShape::LiveMcp => Ok(json!({
                "mode": self.theme.mode,
                "scheme": match tokens.scheme {
                    Scheme::Dark => "dark",
                    Scheme::Light => "light",
                },
                "dark": self.theme.dark_tokens,
                "light": self.theme.light_tokens,
                "customCss": self.theme.custom_css,
                "override": self.theme,
                "tokens": crate::theme::native_tokens(&tokens),
                "resolvedDark": {
                    "window": tokens.colors.window,
                    "panel": tokens.colors.panel,
                    "accent": tokens.colors.accent,
                    "separator": tokens.colors.separator,
                    "text": tokens.colors.text,
                    "textMuted": tokens.colors.muted,
                },
            })),
            ThemeReplyShape::HeadlessMcp => {
                // The dark colours, whichever mode is on.
                let dark = self
                    .theme
                    .resolve(Scheme::Dark, Accessibility::default())
                    .map_err(|e| e.0)?;
                let schema_count = self
                    .theme_schema(Scheme::Dark, Accessibility::default())
                    .map(|v| v.len())
                    .unwrap_or(0);
                Ok(json!({
                    "mode": self.theme.mode,
                    "dark": self.theme.dark_tokens,
                    "light": self.theme.light_tokens,
                    "customCss": self.theme.custom_css,
                    "resolvedDark": {
                        "window": dark.colors.window,
                        "panel": dark.colors.panel,
                        "accent": dark.colors.accent,
                        "separator": dark.colors.separator,
                        "text": dark.colors.text,
                        "textMuted": dark.colors.muted,
                    },
                    "schemaCount": schema_count,
                }))
            }
        }
    }

    /// Executes any shared interface control-plane operation (`layout.*`,
    /// `workspace.*`, `theme.*`, `chrome.*`, `keymap.*`, `controls.*`) purely
    /// against `self`, preserving host-visible reply shapes via `host`.
    pub fn execute(
        &mut self,
        raw_op: &str,
        args: &Value,
        ctx: &ExecuteContext,
        host: HostProfile,
    ) -> Result<ExecuteOutput, String> {
        let op = raw_op.strip_prefix("ext.").unwrap_or(raw_op);
        // Extensions retain their existing contract. Both agent hosts allow
        // individual edits without access to editor templates.
        let agent = !host.allow_editor_presets;
        if agent {
            if op.starts_with("workspace.") && let Some(id) = args["id"].as_str() {
                check_workspace_id(id)?;
            }
            if matches!(op, "controls.mount" | "keymap.bind" | "keymap.set") || op.starts_with("chrome.") {
                check_interface_commands(args)?;
            }
        }
        match op {
            "layout.get" => Ok(ExecuteOutput::read_only(self.layout_reply(host))),
            "layout.set" => {
                let spec = args
                    .get("spec")
                    .or_else(|| args.get("layout"))
                    .unwrap_or(args);
                if let Some(max_panel) = spec
                    .get("maximized_panel")
                    .or_else(|| spec.get("maximizedPanel"))
                    .and_then(Value::as_str)
                {
                    ensure_mutable_panel(max_panel)?;
                }
                self.apply_layout_spec(spec)?;
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.movePanel" => {
                let panel = ensure_mutable_panel(req_str_any(args, &["id", "panelId", "panel"])?)?
                    .to_owned();
                let target = args.get("target");
                let target_name = target.and_then(Value::as_str);
                let is_dock = |name: &&str| {
                    matches!(*name, "left" | "right" | "top" | "bottom" | "center")
                        || self.layout.docks.iter().any(|d| d.id == *name)
                };
                // A target that names a panel leaves the dock to `dockId`.
                let dock_str = target_name
                    .filter(is_dock)
                    .or_else(|| target.and_then(|t| t.get("dock")).and_then(Value::as_str))
                    .or_else(|| target.and_then(|t| t.get("dockId")).and_then(Value::as_str))
                    .or_else(|| args.get("dockId").and_then(Value::as_str))
                    .or_else(|| args.get("dock").and_then(Value::as_str))
                    .or_else(|| args.get("toDock").and_then(Value::as_str))
                    .or(target_name);
                let target_panel = args
                    .get("targetPanel")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        target_name.filter(|s| !is_dock(s) && self.layout.find(s).is_some())
                    })
                    .map(str::to_owned);
                let as_tab = args
                    .get("asTab")
                    .or_else(|| target.and_then(|t| t.get("asTab")))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let index = args
                    .get("index")
                    .or_else(|| target.and_then(|t| t.get("index")))
                    .and_then(Value::as_u64)
                    .map(|i| i as usize);

                if let Some(tp) = target_panel
                    && as_tab
                {
                    ensure_mutable_panel(&tp)?;
                    let _ = self.chrome.floating_panels.remove(&panel);
                    if self.layout.find(&panel).is_none()
                        && crate::layout::PANELS.contains(&panel.as_str())
                    {
                        self.layout
                            .show_panel(&panel, &ctx.panels)
                            .map_err(|e| e.to_string())?;
                    }
                    self.layout.tab_with(&panel, &tp, index)?;
                } else if host.move_into_dock_group && self.layout.find(&panel).is_some() {
                    let dock_idx = match dock_str {
                        Some(dock) => self
                            .layout
                            .docks
                            .iter()
                            .position(|d| d.id == dock)
                            .ok_or_else(|| format!("Unknown dock: {dock}"))?,
                        None => args
                            .get("dock")
                            .or_else(|| args.get("toDock"))
                            .and_then(Value::as_u64)
                            .ok_or_else(|| "Missing dockId or targetPanel".to_owned())?
                            as usize,
                    };
                    let group = args
                        .get("group")
                        .or_else(|| args.get("toGroup"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                    self.layout
                        .move_panel(&panel, dock_idx, group, as_tab)
                        .map_err(|e| e.to_string())?;
                } else if let Some(dock) = dock_str {
                    if panel == "viewer" && dock != "center" {
                        return Err("viewer must remain in center dock".into());
                    }
                    if let Some(group_idx) = args
                        .get("group")
                        .or_else(|| args.get("toGroup"))
                        .and_then(Value::as_u64)
                    {
                        let dock_idx = self
                            .layout
                            .docks
                            .iter()
                            .position(|d| d.id == dock)
                            .ok_or_else(|| format!("Unknown target dock: {dock}"))?;
                        let _ = self.chrome.floating_panels.remove(&panel);
                        self.layout
                            .move_panel(&panel, dock_idx, group_idx as usize, as_tab)
                            .map_err(|e| e.to_string())?;
                    } else {
                        let _ = self.chrome.floating_panels.remove(&panel);
                        if self.layout.find(&panel).is_some() {
                            // A dock that is not there yet has no places: the
                            // move opens it at that edge.
                            if let Some(idx) = index
                                && let Some(dock_idx) =
                                    self.layout.docks.iter().position(|d| d.id == dock)
                            {
                                self.layout
                                    .move_panel(&panel, dock_idx, idx, false)
                                    .map_err(|e| e.to_string())?;
                            } else {
                                let edge = match dock {
                                    "left" => crate::layout::Edge::Left,
                                    "right" => crate::layout::Edge::Right,
                                    "top" => crate::layout::Edge::Top,
                                    "bottom" => crate::layout::Edge::Bottom,
                                    "center" => {
                                        let dock_idx = self
                                            .layout
                                            .docks
                                            .iter()
                                            .position(|d| d.id == "center")
                                            .ok_or_else(|| "Unknown target dock: center".to_owned())?;
                                        self.layout
                                            .move_panel(&panel, dock_idx, 0, true)
                                            .map_err(|e| e.to_string())?;
                                        self.sync_active_record();
                                        return Ok(ExecuteOutput::mutated(self.layout_reply(host)));
                                    }
                                    _ => return Err(format!("Unknown target dock: {dock}")),
                                };
                                self.layout
                                    .move_panel_to(&panel, crate::layout::DropTarget::Edge(edge))
                                    .map_err(|e| e.to_string())?;
                            }
                        } else if matches!(dock, "left" | "right" | "bottom" | "top") {
                            self.dock_floating(&panel, dock)?;
                        } else {
                            return Err(format!("Unknown target dock: {dock}"));
                        }
                    }
                } else {
                    return Err("layout.movePanel requires target dock or targetPanel".into());
                }
                self.sync_active_record();
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.tabWith" => {
                let panel = ensure_mutable_panel(req_str_any(args, &["id", "panelId", "panel"])?)?
                    .to_owned();
                let target_id = ensure_mutable_panel(req_str_any(args, &["targetId", "target"])?)?
                    .to_owned();
                let index = args
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|i| i as usize);
                let _ = self.chrome.floating_panels.remove(&panel);
                if self.layout.find(&panel).is_none() {
                    if self.layout.find(&target_id).is_none() {
                        return Err(format!("Target panel {target_id} is not open"));
                    }
                    if ctx.panels.contains(&panel) {
                        self.layout
                            .show_panel(&panel, &ctx.panels)
                            .map_err(|e| e.to_string())?;
                    }
                }
                self.layout.tab_with(&panel, &target_id, index)?;
                self.sync_active_record();
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.setSizes" => {
                if let Some(dock_id) = args
                    .get("dockId")
                    .or_else(|| args.get("dock"))
                    .and_then(Value::as_str)
                {
                    if let Some(size_val) = args.get("dockSize").or_else(|| args.get("size")) {
                        let size = if size_val.is_null() {
                            None
                        } else {
                            Some(
                                size_val
                                    .as_f64()
                                    .filter(|n| n.is_finite() && *n > 0.0)
                                    .ok_or_else(|| {
                                        "dockSize must be a positive number or null".to_owned()
                                    })? as f32,
                            )
                        };
                        self.layout.set_dock_size(dock_id, size)?;
                    }
                    if let Some(groups_val) = args.get("groupSizes").or_else(|| args.get("sizes")) {
                        let arr = groups_val
                            .as_array()
                            .ok_or_else(|| "groupSizes/sizes must be an array".to_owned())?;
                        let sizes = arr
                            .iter()
                            .map(|v| {
                                if v.is_null() {
                                    Ok(None)
                                } else {
                                    v.as_f64()
                                        .filter(|n| n.is_finite() && *n > 0.0)
                                        .map(|f| Some(f as f32))
                                        .ok_or_else(|| {
                                            "Group sizes must be positive numbers or null"
                                                .to_owned()
                                        })
                                }
                            })
                            .collect::<Result<Vec<Option<f32>>, String>>()?;
                        self.layout.set_group_sizes(dock_id, &sizes)?;
                    }
                } else {
                    let map = args
                        .get("sizesByDock")
                        .or_else(|| args.get("sizes"))
                        .unwrap_or(args)
                        .as_object()
                        .ok_or_else(|| {
                            "layout.setSizes expects { dockId, sizes } or { left?, right?, bottom?, top? }"
                                .to_owned()
                        })?;
                    for (dock_id, v) in map {
                        let size = v
                            .as_f64()
                            .filter(|n| n.is_finite() && *n > 0.0)
                            .ok_or_else(|| format!("Invalid dock size for {dock_id}"))?
                            as f32;
                        if self.layout.docks.iter().any(|d| d.id == *dock_id) {
                            self.layout.set_dock_size(dock_id, Some(size))?;
                        }
                    }
                }
                self.sync_active_record();
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.collapse" => {
                let target_id = ensure_mutable_panel(req_str_any(
                    args,
                    &["id", "panelId", "dockId", "target"],
                )?)?
                .to_owned();
                let collapsed = args
                    .get("collapsed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if self.layout.docks.iter().any(|d| d.id == target_id) {
                    self.layout.set_dock_collapsed(&target_id, collapsed)?;
                } else {
                    self.layout.set_panel_collapsed(&target_id, collapsed)?;
                }
                self.sync_active_record();
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.maximize" => {
                let panel = args
                    .get("id")
                    .or_else(|| args.get("panelId"))
                    .or_else(|| args.get("panel"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                if let Some(id) = panel {
                    ensure_mutable_panel(id)?;
                }
                self.maximize_panel(panel)?;
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.open" => {
                let panel = ensure_mutable_panel(req_str_any(args, &["id", "panelId", "panel"])?)?
                    .to_owned();
                let _ = self.chrome.floating_panels.remove(&panel);
                if self.layout.find(&panel).is_some() {
                    self.layout
                        .set_active_tab(&panel)
                        .map_err(|e| e.to_string())?;
                } else if ctx.panels.contains(&panel) {
                    self.layout
                        .show_panel(&panel, &ctx.panels)
                        .map_err(|e| e.to_string())?;
                } else {
                    return Err(format!("Unknown panel: {panel}"));
                }
                self.sync_active_record();
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.close" => {
                let panel = ensure_mutable_panel(req_str_any(args, &["id", "panelId", "panel"])?)?
                    .to_owned();
                let was_floating = self.chrome.floating_panels.remove(&panel).is_some();
                if self.layout.find(&panel).is_some() {
                    self.layout
                        .close_panel(&panel)
                        .map_err(|e| e.to_string())?;
                } else if host.strict_close && !was_floating {
                    return Err(format!("Panel is not open: {panel}"));
                }
                if self.maximized_panel.as_deref() == Some(panel.as_str()) {
                    self.maximized_panel = None;
                }
                self.sync_active_record();
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }
            "layout.popout" => {
                let panel = ensure_mutable_panel(req_str_any(args, &["id", "panelId", "panel"])?)?
                    .to_owned();
                let r = args.get("rect").unwrap_or(args);
                let [dx, dy, dw, dh] = host.popout_default;
                let rect = FloatingPanelRect {
                    x: r.get("x").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(dx),
                    y: r.get("y").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(dy),
                    width: r.get("width").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(dw),
                    height: r.get("height").and_then(Value::as_f64).map(|v| v as f32).unwrap_or(dh),
                    visible: r.get("visible").and_then(Value::as_bool).unwrap_or(true),
                };
                let stored = self.popout_panel(&panel, rect)?;
                let mut out = json!({
                    "x": stored.x,
                    "y": stored.y,
                    "width": stored.width,
                    "height": stored.height,
                    "visible": stored.visible,
                });
                if host.popout_include_id {
                    out["id"] = json!(panel);
                }
                Ok(ExecuteOutput::mutated(out))
            }
            "layout.dockFloating" => {
                let panel = ensure_mutable_panel(req_str_any(args, &["id", "panelId", "panel"])?)?
                    .to_owned();
                let dock_id = args
                    .get("dockId")
                    .or_else(|| args.get("dock"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(host.dock_floating_default)
                    .ok_or_else(|| "Missing required string field: dockId".to_owned())?;
                self.dock_floating(&panel, dock_id)?;
                Ok(ExecuteOutput::mutated(self.layout_reply(host)))
            }

            "workspace.list" => {
                let mut list = self.list_workspaces();
                if agent {
                    list.retain(|row| !editor_template(&row.id));
                }
                let val = if host.wrap_workspace_list {
                    json!({
                        "activeWorkspaceId": self.active_workspace_id,
                        "workspaces": list,
                    })
                } else {
                    json!(list)
                };
                Ok(ExecuteOutput::read_only(val))
            }
            "workspace.get" => {
                let id = args
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(&self.active_workspace_id)
                    .to_owned();
                let val = if host.enriched_layout && id == self.active_workspace_id {
                    let mut rec = self.export_workspace_json(Some(&id))?;
                    rec["active"] = json!(true);
                    rec["layout"] = self.enriched_layout_json();
                    rec
                } else {
                    self.get_workspace(&id)
                        .ok_or_else(|| format!("Unknown workspace: {id}"))?
                };
                Ok(ExecuteOutput::read_only(val))
            }
            "workspace.activate" => {
                let id = req_str_any(args, &["id"])?.to_owned();
                let prev_km = self.keymap.clone();
                let activated = self.activate_workspace(&id)?;
                let mut out = ExecuteOutput::mutated(activated);
                out.keymap_changed = self.keymap != prev_km;
                Ok(out)
            }
            "workspace.create" => {
                let spec = args.get("spec").unwrap_or(args);
                let name = spec
                    .get("name")
                    .or_else(|| args.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let name = match name {
                    Some(n) => n,
                    None if !host.workspace_return_id => {
                        return Err("Missing required string field: name".into());
                    }
                    None => "Workspace",
                };
                let activate = spec
                    .get("activate")
                    .or_else(|| args.get("activate"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let custom_layout = if let Some(lval) = spec
                    .get("layout")
                    .or_else(|| args.get("layout"))
                    .filter(|v| !v.is_null())
                {
                    let mut layout = self.layout.clone();
                    layout.apply_full_spec(lval)?;
                    Some(layout)
                } else {
                    None
                };
                let prev_km = self.keymap.clone();
                let mut created = self.create_workspace(name, custom_layout)?;
                if activate
                    && let Some(new_id) =
                        created.get("id").and_then(Value::as_str).map(str::to_owned)
                {
                    created = self.activate_workspace(&new_id)?;
                }
                let val = if host.workspace_return_id {
                    json!(created["id"].as_str().unwrap_or_default())
                } else {
                    created
                };
                let mut out = ExecuteOutput::mutated(val);
                out.keymap_changed = self.keymap != prev_km;
                Ok(out)
            }
            "workspace.update" => {
                let id = req_str_any(args, &["id"])?.to_owned();
                let patch = args.get("patch").unwrap_or(args);
                let updated = self.update_workspace(&id, patch)?;
                Ok(ExecuteOutput::mutated(updated))
            }
            "workspace.rename" => {
                let id = req_str_any(args, &["id"])?.to_owned();
                let new_name = req_str_any(args, &["newName", "name", "new_name"])?.to_owned();
                let renamed = self.rename_workspace(&id, &new_name)?;
                Ok(ExecuteOutput::mutated(renamed))
            }
            "workspace.duplicate" => {
                let id = req_str_any(args, &["id"])?.to_owned();
                let new_name = args
                    .get("newName")
                    .or_else(|| args.get("name"))
                    .or_else(|| args.get("new_name"))
                    .and_then(Value::as_str);
                let copy = self.duplicate_workspace(&id, new_name)?;
                let val = if host.workspace_return_id {
                    json!(copy["id"].as_str().unwrap_or_default())
                } else {
                    copy
                };
                Ok(ExecuteOutput::mutated(val))
            }
            "workspace.delete" => {
                let id = req_str_any(args, &["id"])?.to_owned();
                self.delete_workspace(&id)?;
                let val = if host.workspace_delete_bool {
                    json!({ "deleted": true, "id": id })
                } else {
                    json!({ "deleted": id })
                };
                Ok(ExecuteOutput::mutated(val))
            }
            "workspace.reset" => {
                let target = args
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(&self.active_workspace_id)
                    .to_owned();
                if agent {
                    check_workspace_id(&target)?;
                }
                let reset = self.reset_workspace(&target)?;
                Ok(ExecuteOutput::mutated(reset))
            }
            "workspace.export" | "workspace.exportJson" => {
                let val = self.export_workspace_json(args.get("id").and_then(Value::as_str))?;
                let val = if host.workspace_export_string {
                    json!(val.to_string())
                } else {
                    val
                };
                Ok(ExecuteOutput::read_only(val))
            }
            "workspace.import" | "workspace.importJson" => {
                let raw = args
                    .get("json")
                    .or_else(|| args.get("workspace"))
                    .or_else(|| args.get("record"))
                    .unwrap_or(args);
                let parsed: Value = if let Some(s) = raw.as_str() {
                    serde_json::from_str(s).map_err(|e| format!("Invalid JSON: {e}"))?
                } else {
                    raw.clone()
                };
                let activate = args
                    .get("activate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let prev_km = self.keymap.clone();
                if agent {
                    check_workspace_import(&parsed, &self.keymap)?;
                }
                let imported = self.import_workspace_json(&parsed, activate)?;
                let val = if host.workspace_return_id {
                    json!(imported["id"].as_str().unwrap_or_default())
                } else {
                    imported
                };
                let mut out = ExecuteOutput::mutated(val);
                out.keymap_changed = self.keymap != prev_km;
                Ok(out)
            }
            "workspace.applyPreset" if host.allow_editor_presets => {
                let preset_id = req_str_any(args, &["id", "presetId", "preset"])?.to_owned();
                let prev_km = self.keymap.clone();
                if self.apply_named_preset(&preset_id).is_err() {
                    self.activate_workspace(&preset_id)?;
                }
                let mut out = ExecuteOutput::mutated(json!({
                    "preset": preset_id,
                    "workspaceId": self.active_workspace_id,
                    "layout": self.layout_reply(host),
                }));
                out.keymap_changed = self.keymap != prev_km;
                Ok(out)
            }

            "theme.get" => Ok(ExecuteOutput::read_only(
                self.theme_reply(op, ctx, host)?,
            )),
            "theme.setMode" => {
                let mode = args
                    .get("mode")
                    .and_then(|v| if v.is_null() { None } else { v.as_str() });
                self.set_theme_mode(mode)?;
                Ok(ExecuteOutput::mutated(self.theme_reply(op, ctx, host)?))
            }
            "theme.patch" => {
                let scheme = parse_scheme_opt(args.get("scheme").and_then(Value::as_str))?;
                let mut str_entries: Vec<(String, String)> = Vec::new();
                let mut num_entries: Vec<(String, f64)> = Vec::new();
                let mut collect = |map: &serde_json::Map<String, Value>, skip_meta: bool| -> Result<(), String> {
                    for (k, v) in map {
                        if skip_meta && matches!(k.as_str(), "scheme" | "numeric") {
                            continue;
                        }
                        if let Some(s) = v.as_str() {
                            str_entries.push((k.clone(), s.to_owned()));
                        } else if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
                            num_entries.push((k.clone(), n));
                        } else {
                            return Err(format!("Unsupported theme token value for {k}"));
                        }
                    }
                    Ok(())
                };
                if let Some(tokens) = args
                    .get("tokens")
                    .or_else(|| args.get("patch"))
                    .and_then(Value::as_object)
                {
                    collect(tokens, false)?;
                } else if args.get("tokens").is_none()
                    && args.get("patch").is_none()
                    && args.get("numeric").is_none()
                {
                    let obj = args
                        .as_object()
                        .ok_or_else(|| "theme.patch expects a tokens object".to_owned())?;
                    collect(obj, true)?;
                }
                if let Some(numeric) = args.get("numeric").and_then(Value::as_object) {
                    for (k, v) in numeric {
                        let n = v
                            .as_f64()
                            .filter(|n| n.is_finite())
                            .ok_or_else(|| format!("Numeric token {k} must be a finite number"))?;
                        num_entries.push((k.clone(), n));
                    }
                }
                if !str_entries.is_empty() {
                    self.patch_theme_tokens(scheme, str_entries)?;
                }
                if !num_entries.is_empty() {
                    let refs: Vec<(&str, f64)> =
                        num_entries.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                    self.patch_theme_numeric(scheme, refs)?;
                }
                Ok(ExecuteOutput::mutated(self.theme_reply(op, ctx, host)?))
            }
            "theme.applyCss" => {
                let css = args.get("css").and_then(|v| {
                    if v.is_null() {
                        None
                    } else {
                        v.as_str().map(str::to_owned)
                    }
                });
                self.set_theme_custom_css(css);
                Ok(ExecuteOutput::mutated(self.theme_reply(op, ctx, host)?))
            }
            "theme.reset" => {
                let keys: Option<Vec<String>> = args
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    });
                self.reset_theme(keys.as_deref());
                Ok(ExecuteOutput::mutated(self.theme_reply(op, ctx, host)?))
            }
            "theme.schema" => {
                let scheme = parse_scheme_opt(args.get("scheme").and_then(Value::as_str))?
                    .unwrap_or(ctx.fallback_scheme);
                let accessibility = parse_accessibility_opt(
                    args.get("accessibility").and_then(Value::as_str),
                    ctx.accessibility,
                )?;
                let entries = self.theme_schema(scheme, accessibility)?;
                let val = serde_json::to_value(entries).map_err(|e| e.to_string())?;
                Ok(ExecuteOutput::read_only(val))
            }

            "chrome.get" => {
                let val = serde_json::to_value(&self.chrome).map_err(|e| e.to_string())?;
                Ok(ExecuteOutput::read_only(val))
            }
            "chrome.toolbar.get" => Ok(ExecuteOutput::read_only(
                self.chrome.toolbar.to_camel_json(),
            )),
            "chrome.toolbar" | "chrome.toolbar.set" => {
                let patch = args.get("patch").unwrap_or(args);
                let reset = args
                    .get("reset")
                    .and_then(Value::as_bool)
                    .or_else(|| patch.get("reset").and_then(Value::as_bool))
                    .unwrap_or(false);
                let next = if reset {
                    ToolbarOverride::default()
                } else {
                    let mut cur = if host.chrome_replace_overrides {
                        ToolbarOverride::default()
                    } else {
                        self.chrome.toolbar.clone()
                    };
                    cur.apply_patch(patch)?;
                    if host.preserve_raw_tool_segments
                        && let Some(raw) = patch
                            .get("toolSegments")
                            .or_else(|| patch.get("tool_segments"))
                            .filter(|v| !v.is_null())
                    {
                        cur.tool_segments = Some(parse_string_list(raw, "toolSegments")?);
                    }
                    if cur.hidden.iter().any(|id| is_protected_surface(id)) {
                        return Err("settings cannot be hidden in the toolbar".into());
                    }
                    cur
                };
                self.chrome.set_toolbar(next)?;
                let val = if op == "chrome.toolbar" {
                    serde_json::to_value(&self.chrome.toolbar).unwrap_or(Value::Null)
                } else {
                    self.chrome.toolbar.to_camel_json()
                };
                Ok(ExecuteOutput::chrome(val))
            }
            "chrome.strings.get" => Ok(ExecuteOutput::read_only(json!(self.chrome.strings))),
            "chrome.strings.set" | "chrome.strings.clear" => {
                if op == "chrome.strings.clear" {
                    self.chrome.strings.clear();
                } else {
                    let map = args
                        .get("strings")
                        .unwrap_or(args)
                        .as_object()
                        .ok_or_else(|| "strings is { word: replacement }".to_owned())?;
                    let mut next = self.chrome.strings.clone();
                    for (from, to) in map {
                        match to {
                            Value::Null => {
                                next.remove(from);
                            }
                            Value::String(to) if from.len() <= 200 && to.len() <= 200 => {
                                next.insert(from.clone(), to.clone());
                            }
                            _ => {
                                return Err("Each rename is a word or phrase to a word or phrase (null removes it)".into());
                            }
                        }
                    }
                    if next.len() > 2000 {
                        return Err("At most 2000 renames".into());
                    }
                    self.chrome.strings = next;
                }
                let mut out = ExecuteOutput::chrome(json!(self.chrome.strings));
                out.strings_changed = true;
                Ok(out)
            }
            "chrome.panelHeaders.get" => {
                Ok(ExecuteOutput::read_only(json!(self.chrome.panel_headers)))
            }
            "chrome.panelHeaders" | "chrome.panelHeaders.set" | "chrome.panelHeaders.clear" => {
                let clear = op == "chrome.panelHeaders.clear"
                    || (op == "chrome.panelHeaders"
                        && args.get("clear").and_then(Value::as_bool).unwrap_or(false));
                let panel_id = args
                    .get("panelId")
                    .or_else(|| args.get("panel"))
                    .or_else(|| args.get("id"))
                    .and_then(Value::as_str);
                if let Some(id) = panel_id {
                    ensure_mutable_panel(id)?;
                }
                if clear {
                    self.chrome.clear_panel_header(panel_id);
                } else {
                    let id = panel_id
                        .ok_or_else(|| "Missing panelId".to_owned())?
                        .to_owned();
                    let p = args.get("patch").unwrap_or(args);
                    let hdr = if host.chrome_replace_overrides {
                        serde_json::from_value(p.clone())
                            .map_err(|e| format!("Invalid panel header patch: {e}"))?
                    } else {
                        let mut hdr = self
                            .chrome
                            .panel_headers
                            .get(&id)
                            .cloned()
                            .unwrap_or_default();
                        if let Some(t) = p.get("title") {
                            hdr.title = t.as_str().map(str::to_owned);
                        }
                        if let Some(i) = p.get("icon") {
                            hdr.icon = i.as_str().map(str::to_owned);
                        }
                        if let Some(b) = p.get("badge") {
                            hdr.badge = b.as_str().map(str::to_owned);
                        }
                        if let Some(h) = p.get("hidden").and_then(Value::as_bool) {
                            hdr.hidden = Some(h);
                        }
                        hdr
                    };
                    self.chrome.set_panel_header(&id, hdr)?;
                }
                Ok(ExecuteOutput::chrome(json!(self.chrome.panel_headers)))
            }
            "chrome.statusBar.get" => Ok(ExecuteOutput::read_only(
                self.chrome.status_bar.to_camel_json(),
            )),
            "chrome.statusBar" | "chrome.statusBar.set" => {
                let p = args.get("patch").unwrap_or(args);
                let next = if host.chrome_replace_overrides {
                    serde_json::from_value(p.clone())
                        .map_err(|e| format!("Invalid status bar override: {e}"))?
                } else {
                    let mut cur = self.chrome.status_bar.clone();
                    cur.apply_patch(p);
                    cur
                };
                self.chrome.set_status_bar(next);
                let val = if op == "chrome.statusBar" {
                    serde_json::to_value(&self.chrome.status_bar).unwrap_or(Value::Null)
                } else {
                    self.chrome.status_bar.to_camel_json()
                };
                Ok(ExecuteOutput::chrome(val))
            }
            "chrome.window.get" => Ok(ExecuteOutput::read_only(json!(self.chrome.window))),
            "chrome.window.set" => {
                let p = args.get("patch").unwrap_or(args);
                let panel = match p.get("panel") {
                    Some(Value::Null) => None,
                    Some(Value::String(id)) => Some(id.trim().to_owned()),
                    Some(_) => return Err("panel is an extension panel's id, or null for the standard interface".into()),
                    None => match &self.chrome.window {
                        Some(window) => Some(window.panel.clone()),
                        None => return Err("Name the panel that takes the window: { panel: \"my-interface\" }".into()),
                    },
                };
                let navigation = match p.get("navigation") {
                    None => self.chrome.window.as_ref().is_none_or(|window| window.navigation),
                    Some(Value::Null) => true,
                    Some(Value::Bool(navigation)) => *navigation,
                    Some(_) => return Err("navigation is true or false".into()),
                };
                let next = panel.map(|panel| WindowInterface { panel, navigation });
                if let Some(next) = &next {
                    next.validate()?;
                }
                self.chrome.window = next;
                Ok(ExecuteOutput::chrome(json!(self.chrome.window)))
            }
            "chrome.timeline.get" => Ok(ExecuteOutput::read_only(
                self.chrome.timeline.to_camel_json(),
            )),
            "chrome.timeline.set" => {
                let p = args.get("patch").unwrap_or(args);
                let mut tl = self.chrome.timeline.clone();
                tl.apply_checked(p)?;
                self.chrome.set_timeline(tl);
                let mut out = ExecuteOutput::chrome(self.chrome.timeline.to_camel_json());
                out.timeline_chrome_changed = true;
                Ok(out)
            }

            "keymap.get" => {
                let mut val = self.export_keymap_json();
                if host.unwrap_keymap_collections {
                    val["conflicts"] = clashes_json(&self.keymap_conflicts());
                }
                Ok(ExecuteOutput::read_only(val))
            }
            "keymap.presets" if host.allow_editor_presets => {
                let presets: Vec<Value> = crate::keymap::list_presets()
                    .into_iter()
                    .map(|(id, label)| json!({"id": id, "label": label}))
                    .collect();
                Ok(ExecuteOutput::read_only(json!({ "presets": presets })))
            }
            "keymap.setPreset" if host.allow_editor_presets => {
                let preset = req_str_any(args, &["id", "presetId", "preset"])?.to_owned();
                let km = self.apply_keymap_preset(&preset)?;
                let mut out = ExecuteOutput::mutated(crate::keymap::to_value(&km));
                out.keymap_changed = true;
                Ok(out)
            }
            "keymap.bind" => {
                let command = req_str_any(args, &["command"])?.to_owned();
                let keys = parse_key_list(args)?;
                let cmd_args = args
                    .get("args")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let km = self.bind_key(&command, &keys, cmd_args)?;
                let mut out = ExecuteOutput::mutated(crate::keymap::to_value(&km));
                out.keymap_changed = true;
                Ok(out)
            }
            "keymap.unbind" => {
                let command = req_str_any(args, &["command"])?.to_owned();
                let keys = parse_key_list_optional(args);
                let km = self.unbind_key(&command, &keys)?;
                let mut out = ExecuteOutput::mutated(crate::keymap::to_value(&km));
                out.keymap_changed = true;
                Ok(out)
            }
            "keymap.conflicts" => {
                let conflicts = clashes_json(&self.keymap_conflicts());
                let val = if host.unwrap_keymap_collections {
                    conflicts
                } else {
                    json!({ "conflicts": conflicts })
                };
                Ok(ExecuteOutput::read_only(val))
            }
            "keymap.set" => {
                let val = args
                    .get("keymap")
                    .or_else(|| args.get("value"))
                    .unwrap_or(args);
                let km = if agent {
                    if val.get("preset").is_some() || !val["bindings"].is_array() {
                        return Err("pm.keymap.set takes only a bindings array in {bindings}.".into());
                    }
                    self.import_keymap_json(&json!({"preset": self.keymap.preset, "bindings": val["bindings"]}))?
                } else {
                    self.import_keymap_json(val)?
                };
                let mut out = ExecuteOutput::mutated(crate::keymap::to_value(&km));
                out.keymap_changed = true;
                Ok(out)
            }

            "controls.inventory" => {
                let mut inventory = self.controls_inventory();
                if agent && let Some(fields) = inventory.as_object_mut() {
                    fields.remove("validPresets");
                }
                Ok(ExecuteOutput::read_only(inventory))
            }
            "controls.get" => {
                let target = args.get("target").and_then(Value::as_str);
                Ok(ExecuteOutput::read_only(self.controls_get(target)))
            }
            "controls.set" => {
                let target = req_str_any(args, &["target"])?.to_owned();
                let style = match args.get("style") {
                    Some(Value::Null) => return Err("controls.set requires style object".into()),
                    Some(s) => s,
                    None if args
                        .as_object()
                        .is_some_and(|m| m.keys().any(|k| k != "target")) =>
                    {
                        args
                    }
                    None => return Err("controls.set requires style object".into()),
                };
                Ok(ExecuteOutput::mutated(self.controls_set(&target, style)?))
            }
            "controls.setMany" => {
                let map = args
                    .get("styles")
                    .or_else(|| args.get("map"))
                    .unwrap_or(args);
                Ok(ExecuteOutput::mutated(self.controls_set_many(map)?))
            }
            "controls.preset" if host.allow_editor_presets => {
                let name = req_str_any(args, &["name", "preset", "id"])?.to_owned();
                Ok(ExecuteOutput::mutated(self.controls_preset(&name)?))
            }
            "controls.mount" => {
                let target = req_str_any(args, &["target"])?.to_owned();
                let spec = args
                    .get("spec")
                    .or_else(|| args.get("component"))
                    .filter(|v| !v.is_null())
                    .ok_or_else(|| "Missing required field: spec".to_owned())?;
                let mode = args.get("mode").and_then(Value::as_str);
                Ok(ExecuteOutput::mutated(
                    self.controls_mount(&target, spec, mode)?,
                ))
            }
            "controls.unmount" => {
                let target = req_str_any(args, &["target"])?.to_owned();
                Ok(ExecuteOutput::mutated(self.controls_unmount(&target)?))
            }
            "controls.reset" => {
                let target = args.get("target").and_then(Value::as_str);
                Ok(ExecuteOutput::mutated(self.controls_reset(target)?))
            }

            _ => Err(format!("Unknown control plane op: {raw_op}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_carries_open_extension_tabs_once_and_respects_destination_and_opt_out() {
        let mut source = EditorControlPlane::default();
        let (d, g, _) = source.layout.find("inspector").unwrap();
        for id in ["mine.tools", "mine.closed", "panel-build-temp"] {
            source.layout.docks[d].groups[g].tabs.push(id.into());
        }
        let mut dest = EditorControlPlane::default();
        let mut record = dest.get_workspace(&dest.active_workspace_id).unwrap();
        record["dismissedPanels"] = json!(["mine.closed"]);
        dest.upsert_record(record);
        let before = dest.clone();
        dest.carry_panels(&source);
        let once = dest.clone();
        dest.carry_panels(&source);
        assert_eq!(dest, once);
        assert!(dest.layout.find("mine.tools").is_some());
        assert!(dest.layout.find("mine.closed").is_none());
        assert!(dest.layout.find("panel-build-temp").is_none());
        assert!(dest.layout.validate().is_ok());
        let mut retiring = before.clone();
        retiring.carry_panels_except(&source, &["mine.tools".to_owned()].into());
        assert!(retiring.layout.find("mine.tools").is_none());
        let mut explicit = source.clone();
        explicit.apply_layout_spec(&before.layout_spec()).unwrap();
        assert!(explicit.layout.find("mine.tools").is_none());
        source.close_extension_panels = true;
        let mut off = before;
        off.carry_panels(&source);
        assert!(off.layout.find("mine.tools").is_none());
    }

    #[test]
    fn extensions_move_a_panel_into_a_docks_group_and_agents_open_one_at_its_edge() {
        let groups = |host, args: Value| {
            let mut plane = EditorControlPlane::default();
            let panel = plane.layout.docks.iter().find(|d| d.id == "left").unwrap().groups[0].tabs[0].clone();
            let right = plane.layout.docks.iter().position(|d| d.id == "right").unwrap();
            let mut args = args;
            args["panelId"] = json!(panel);
            if args["dock"] == "index" {
                args["dock"] = json!(right);
            }
            let before = plane.layout.docks[right].groups.len();
            plane.execute("layout.movePanel", &args, &ExecuteContext::default(), host).unwrap();
            let after = &plane.layout.docks[right].groups;
            (after.len() - before, after[0].tabs.contains(&panel))
        };
        assert_eq!(groups(HostProfile::EXTENSION, json!({"dockId": "right"})), (0, true));
        assert_eq!(groups(HostProfile::EXTENSION, json!({"dock": "index"})), (0, true));
        assert_eq!(groups(HostProfile::EXTENSION, json!({"dockId": "right", "asTab": false})).0, 1);
        assert_eq!(groups(HostProfile::LIVE_MCP, json!({"dockId": "right"})).0, 1);
    }

    #[test]
    fn moving_a_panel_reads_the_dock_it_names() {
        let ctx = ExecuteContext::default();
        // A panel as `target` with `asTab: false` leaves the dock to `dockId`.
        let mut plane = EditorControlPlane::default();
        plane
            .execute(
                "layout.movePanel",
                &json!({"panelId": "assets", "target": "timeline", "asTab": false, "dockId": "right"}),
                &ctx,
                HostProfile::EXTENSION,
            )
            .unwrap();
        let (dock, ..) = plane.layout.find("assets").unwrap();
        assert_eq!(plane.layout.docks[dock].id, "right");

        // A dock nobody has opened yet opens at its edge, whatever the index.
        let mut plane = EditorControlPlane::default();
        assert!(!plane.layout.docks.iter().any(|d| d.id == "top"));
        plane
            .execute(
                "layout.movePanel",
                &json!({"panelId": "assets", "target": {"dock": "top", "index": 0}}),
                &ctx,
                HostProfile::LIVE_MCP,
            )
            .unwrap();
        let (dock, ..) = plane.layout.find("assets").unwrap();
        assert_eq!(plane.layout.docks[dock].id, "top");
    }

    #[test]
    fn an_extensions_own_panel_opens_from_floating_or_closed() {
        let ctx = ExecuteContext {
            panels: Panels::new(vec![("mine.panel".into(), "Mine".into())]),
            ..Default::default()
        };
        for host in [HostProfile::EXTENSION, HostProfile::LIVE_MCP] {
            let mut plane = EditorControlPlane::default();
            plane.chrome.floating_panels.insert(
                "mine.panel".into(),
                FloatingPanelRect { x: 0., y: 0., width: 300., height: 200., visible: true },
            );
            let open = json!({"panelId": "mine.panel"});
            plane.execute("layout.open", &open, &ctx, host).unwrap();
            assert!(plane.layout.find("mine.panel").is_some());
            assert!(plane.chrome.floating_panels.is_empty());
            plane.execute("layout.close", &open, &ctx, host).unwrap();
            plane.execute("layout.open", &open, &ctx, host).unwrap();
            assert!(plane.layout.find("mine.panel").is_some());
            assert!(plane.execute("layout.open", &json!({"panelId": "nobodys"}), &ctx, host).is_err());
        }
    }

    #[test]
    fn resolved_dark_stays_dark_in_light_mode() {
        let mut plane = EditorControlPlane::default();
        let ctx = ExecuteContext::default();
        let window = |plane: &mut EditorControlPlane, mode| {
            plane
                .execute("theme.setMode", &json!({"mode": mode}), &ctx, HostProfile::HEADLESS_MCP)
                .unwrap()
                .value["resolvedDark"]["window"]
                .clone()
        };
        assert_eq!(window(&mut plane, "light"), window(&mut plane, "dark"));
    }

    #[test]
    fn apply_named_preset_after_effects_and_atomic_snapshot_restore() {
        let mut plane = EditorControlPlane::default();
        let before = plane.capture_ui_snapshot();
        assert!(!plane.layout.full_width_bottom);

        plane.apply_named_preset("after-effects").unwrap();
        assert!(plane.layout.full_width_bottom);
        assert_eq!(plane.active_workspace_id, "after-effects");
        assert_eq!(plane.keymap.preset, "after-effects");
        assert_eq!(
            plane.chrome.panel_headers["assets"].title.as_deref(),
            Some("Project")
        );
        assert_eq!(
            plane.chrome.panel_headers["viewer"].title.as_deref(),
            Some("Composition")
        );
        assert_eq!(
            plane
                .chrome
                .toolbar
                .order
                .as_ref()
                .and_then(|o| o.first())
                .map(String::as_str),
            Some("tools")
        );
        let ae_tokens = plane
            .theme
            .resolve(pm_design::Scheme::Dark, pm_design::Accessibility::default())
            .unwrap();
        assert_eq!(ae_tokens.colors.window, 0x1D1D1D);
        assert_eq!(ae_tokens.colors.panel, 0x232323);
        assert_eq!(ae_tokens.colors.accent, 0x2D8CEB);
        assert_eq!(ae_tokens.colors.separator, 0x383838);

        // Failed preset leaves valid state untouched.
        assert!(plane.apply_named_preset("does-not-exist").is_err());
        assert_eq!(plane.active_workspace_id, "after-effects");

        // Snapshot restore reverts layout, theme, chrome, and keymap atomically.
        plane.restore_ui_snapshot(&before).unwrap();
        assert!(!plane.layout.full_width_bottom);
        assert_ne!(plane.active_workspace_id, "after-effects");
        assert!(plane.chrome.panel_headers.is_empty());
        assert_ne!(
            plane
                .theme
                .resolve(pm_design::Scheme::Dark, pm_design::Accessibility::default())
                .unwrap()
                .colors
                .window,
            0x1D1D1D
        );
    }

    /// A mash applied before its workspace is made survives switching to
    /// that workspace; a built-in workspace still resets to stock.
    #[test]
    fn a_workspace_made_from_a_customised_interface_keeps_its_look() {
        let mut plane = EditorControlPlane::default();
        let mut timeline = plane.chrome.timeline.clone();
        timeline.apply_patch(&json!({ "magneticStyle": true, "clipRadius": 6 }));
        plane.chrome.timeline = timeline.clone();
        let mut header = PanelHeaderOverride::default();
        header.title = Some("Libraries".into());
        plane.chrome.panel_headers.insert("assets".into(), header);
        let created = plane.create_workspace("AE × FCP", None).unwrap();
        let id = workspace::record_id(&created).unwrap().to_owned();
        assert!(created.get("interfaceMod").is_some());
        assert_eq!(
            created["chrome"]["timeline"]["magneticStyle"],
            json!(true),
            "the record the project's workspace becomes carries the timeline's chrome"
        );
        plane.activate_workspace(&id).unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), timeline.to_camel_json());
        assert_eq!(
            plane.chrome.panel_headers["assets"].title.as_deref(),
            Some("Libraries")
        );
        plane.activate_workspace("design").unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), TimelineChromeOverride::default().to_camel_json());
        plane.activate_workspace(&id).unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), timeline.to_camel_json(), "back on it, the look returns");
        // A stock interface makes a workspace with no look of its own.
        let mut stock = EditorControlPlane::default();
        let plain = stock.create_workspace("Plain", None).unwrap();
        assert!(plain.get("interfaceMod").is_none());
    }

    /// Leaving a mod's page for a plain one leaves none of the mod running:
    /// its words, the built-ins its extensions stand in for, the extensions
    /// it owns and its keys; coming back brings all of them back.
    #[test]
    fn leaving_a_mods_page_turns_the_whole_mod_off() {
        let mut plane = EditorControlPlane::default();
        plane.chrome.strings.insert("Layer".into(), "Clip".into());
        plane.chrome.panel_replacements.insert("timeline".into(), "fcp-timeline".into());
        plane.chrome.extensions.insert("fcp-keys".into());
        plane.keymap = keymap::Keymap { preset: "final-cut-pro".into(), bindings: vec![] };
        let created = plane.create_workspace("Final Cut", None).unwrap();
        let id = workspace::record_id(&created).unwrap().to_owned();
        plane.activate_workspace(&id).unwrap();
        plane.activate_workspace("design").unwrap();
        assert!(plane.chrome.strings.is_empty());
        assert!(plane.chrome.panel_replacements.is_empty());
        assert!(plane.chrome.extensions.is_empty());
        assert_eq!(plane.keymap, keymap::Keymap::default(), "Powermove's own keys");
        plane.activate_workspace(&id).unwrap();
        assert_eq!(plane.chrome.panel_replacements["timeline"], "fcp-timeline");
        assert!(plane.chrome.extensions.contains("fcp-keys"));
        assert_eq!(plane.chrome.strings["Layer"], "Clip");
    }

    /// A change on a page that carries its own interface stays with it; a
    /// built-in or plain page is never rewritten.
    #[test]
    fn a_later_change_on_a_captured_page_stays_with_it() {
        let mut plane = EditorControlPlane::default();
        let page = plane.create_workspace("Edit page", None).unwrap();
        let page = workspace::record_id(&page).unwrap().to_owned();
        plane.activate_workspace(&page).unwrap();
        assert!(!plane.recapture_active_page(), "a plain page has no interface to keep");
        let mut timeline = plane.chrome.timeline.clone();
        timeline.apply_patch(&json!({ "showColumnHeaders": true }));
        plane.chrome.timeline = timeline;
        plane.update_workspace(&page, &json!({ "captureInterface": true })).unwrap();
        let mut taller = plane.chrome.timeline.clone();
        taller.apply_patch(&json!({ "rowHeight": 48 }));
        plane.chrome.timeline = taller.clone();
        assert!(plane.recapture_active_page());
        plane.activate_workspace("design").unwrap();
        assert!(!plane.recapture_active_page(), "built-in");
        plane.activate_workspace(&page).unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), taller.to_camel_json(), "the taller tracks came back with the page");
    }

    /// A mash's pages, made before the look and the page bar that switches
    /// between them, take the look afterwards and keep it as they switch.
    #[test]
    fn pages_made_before_the_mash_take_it_when_captured() {
        let mut plane = EditorControlPlane::default();
        let edit = plane.create_workspace("Edit page", None).unwrap();
        let motion = plane.create_workspace("Motion page", None).unwrap();
        let (edit, motion) = (
            workspace::record_id(&edit).unwrap().to_owned(),
            workspace::record_id(&motion).unwrap().to_owned(),
        );
        let mut timeline = plane.chrome.timeline.clone();
        timeline.apply_patch(&json!({ "showColumnHeaders": true }));
        plane.chrome.timeline = timeline.clone();
        // Before the capture, switching pages drops the look.
        plane.activate_workspace(&motion).unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), TimelineChromeOverride::default().to_camel_json());
        plane.chrome.timeline = timeline.clone();
        for id in [&edit, &motion] {
            let record = plane.update_workspace(id, &json!({ "captureInterface": true })).unwrap();
            assert!(record.get("interfaceMod").is_some());
        }
        plane.activate_workspace(&edit).unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), timeline.to_camel_json());
        plane.activate_workspace(&motion).unwrap();
        assert_eq!(plane.chrome.timeline.to_camel_json(), timeline.to_camel_json(), "the look holds across the pages");
        // A built-in workspace keeps Powermove's own interface.
        assert!(plane.update_workspace("design", &json!({ "captureInterface": true })).is_err());
    }

    /// A saved choice of tools or columns keeps what it chose, and anything
    /// an update added since (not in what the choice knew of) shows too.
    #[test]
    fn what_an_update_adds_shows_beside_a_saved_choice() {
        let mut tb = ToolbarOverride::default();
        tb.apply_patch(&json!({ "toolSegments": ["select", "text"] })).unwrap();
        assert_eq!(tb.effective_tool_segments().unwrap(), vec!["toolSelect", "toolText"]);
        // As if saved before the Rotate tool shipped.
        tb.known_tools = Some(tb.known_tools.clone().unwrap().into_iter().filter(|t| t != "toolRotate").collect());
        assert_eq!(tb.effective_tool_segments().unwrap(), vec!["toolSelect", "toolText", "toolRotate"]);
        // A choice saved before choices were recorded knew the tools of then.
        tb.known_tools = None;
        assert_eq!(tb.effective_tool_segments().unwrap(), vec!["toolSelect", "toolText"]);

        let mut tl = TimelineChromeOverride::default();
        tl.apply_patch(&json!({ "columns": ["visibility", "lock"] }));
        assert_eq!(tl.effective_columns().unwrap(), vec!["visibility", "lock"]);
        tl.known_columns = Some(tl.known_columns.clone().unwrap().into_iter().filter(|c| c != "label").collect());
        assert_eq!(tl.effective_columns().unwrap(), vec!["visibility", "lock", "label"]);
        assert_eq!(tl.to_camel_json()["columns"], json!(["visibility", "lock", "label"]));
    }

    #[test]
    fn a_beat_grid_is_kept_sorted_and_removed_by_null() {
        let mut timeline = TimelineChromeOverride::default();
        timeline.apply_patch(&json!({ "beatGrid": { "beats": [1.5, 0.5, 1.0, -1, 1.0], "downbeats": [0.5] } }));
        let grid = timeline.beat_grid.clone().unwrap();
        assert_eq!(grid.beats, vec![0.5, 1.0, 1.5]);
        assert_eq!(timeline.to_camel_json()["beatGrid"]["downbeats"], json!([0.5]));
        timeline.apply_patch(&json!({ "beatGrid": null }));
        assert!(timeline.beat_grid.is_none());
    }

    #[test]
    fn a_page_keeps_its_own_agent_suggestions() {
        let mut plane = EditorControlPlane::default();
        let page = plane.create_workspace("Color page", None).unwrap();
        let page = workspace::record_id(&page).unwrap().to_owned();
        let starters = json!([{ "label": "Match these shots", "prompt": "Match the grade of every shot to the hero shot" }]);
        let record = plane.update_workspace(&page, &json!({ "agentStarters": starters })).unwrap();
        assert_eq!(
            record["agentStarters"],
            json!([["Match these shots", "Match the grade of every shot to the hero shot"]])
        );
        // Too many, an over-long label or a missing prompt is refused.
        let long = json!([{ "label": "A label far too long to fit on a button", "prompt": "x" }]);
        assert!(plane.update_workspace(&page, &json!({ "agentStarters": long })).is_err());
        assert!(plane.update_workspace(&page, &json!({ "agentStarters": [{ "label": "Go" }] })).is_err());
        let four = json!([{ "label": "a", "prompt": "a" }, { "label": "b", "prompt": "b" },
            { "label": "c", "prompt": "c" }, { "label": "d", "prompt": "d" }]);
        assert!(plane.update_workspace(&page, &json!({ "agentStarters": four })).is_err());
        // null gives Powermove's own back; a built-in page keeps them.
        let record = plane.update_workspace(&page, &json!({ "agentStarters": null })).unwrap();
        assert!(record.get("agentStarters").is_none());
        assert!(plane.update_workspace("design", &json!({ "agentStarters": starters })).is_err());
    }

    #[test]
    fn workspace_crud_floating_panels_and_settings_protection() {
        let mut plane = EditorControlPlane::default();
        let created = plane.create_workspace("Custom AE", None).unwrap();
        let custom_id = workspace::record_id(&created).unwrap().to_owned();
        plane.activate_workspace(&custom_id).unwrap();
        assert_eq!(plane.active_workspace_id, custom_id);

        plane.rename_workspace(&custom_id, "Renamed AE").unwrap();
        let dup = plane
            .duplicate_workspace(&custom_id, Some("Dup AE"))
            .unwrap();
        let dup_id = workspace::record_id(&dup).unwrap().to_owned();

        // Pop out inspector and verify export/import round-trip.
        plane
            .popout_panel(
                "inspector",
                FloatingPanelRect {
                    x: 40.,
                    y: 80.,
                    width: 340.,
                    height: 520.,
                    visible: true,
                },
            )
            .unwrap();
        assert!(plane.chrome.floating_panels.contains_key("inspector"));
        assert!(plane.layout.find("inspector").is_none());

        let mut exported = plane.export_workspace_json(Some(&custom_id)).unwrap();
        exported.as_object_mut().unwrap().remove("id");
        exported["name"] = json!("Imported AE");
        let imported = plane.import_workspace_json(&exported, false).unwrap();
        let imported_id = workspace::record_id(&imported).unwrap().to_owned();
        assert_ne!(imported_id, custom_id);

        plane.dock_floating("inspector", "right").unwrap();
        assert!(!plane.chrome.floating_panels.contains_key("inspector"));
        assert!(plane.layout.find("inspector").is_some());

        // Builtins and settings cannot be deleted / hidden / popped out.
        assert!(plane.delete_workspace("editing").is_err());
        assert!(
            plane
                .popout_panel(
                    VIEWER,
                    FloatingPanelRect {
                        x: 0.,
                        y: 0.,
                        width: 400.,
                        height: 300.,
                        visible: true,
                    }
                )
                .is_err()
        );
        assert!(
            plane
                .chrome
                .set_panel_header("settings", PanelHeaderOverride::default())
                .is_err()
        );
        assert!(
            plane
                .chrome
                .set_toolbar(ToolbarOverride {
                    hidden: vec!["settings".into()],
                    ..ToolbarOverride::default()
                })
                .is_err()
        );

        plane.delete_workspace(&dup_id).unwrap();
        plane.delete_workspace(&imported_id).unwrap();
        plane.delete_workspace(&custom_id).unwrap();
        assert!(
            plane
                .list_workspaces()
                .iter()
                .any(|w| w.id == plane.active_workspace_id && w.active)
        );
    }

    #[test]
    fn toolbar_override_validation_patch_ae_preset_and_snapshot_rollback() {
        let mut plane = EditorControlPlane::default();
        let before = plane.capture_ui_snapshot();

        plane.apply_named_preset("after-effects").unwrap();
        assert_eq!(plane.chrome.toolbar.centered, Some(Vec::new()));
        assert_eq!(
            plane.chrome.toolbar.style.as_deref(),
            Some("unifiedCompact")
        );
        assert!(
            plane
                .chrome
                .toolbar
                .order
                .as_deref()
                .is_some_and(|o| o.iter().any(|item| item == "flexibleSpace")),
            "AE toolbar keeps agent/export/settings trailing right via flexibleSpace"
        );

        // Unknown style / displayMode rejected with clear error listing valid options.
        let bad_style = plane
            .chrome
            .toolbar
            .apply_patch(&json!({ "style": "floatingRibbon" }))
            .unwrap_err();
        assert!(bad_style.contains("unifiedCompact"), "{bad_style}");
        assert!(bad_style.contains("automatic"), "{bad_style}");

        let bad_mode = plane
            .chrome
            .toolbar
            .apply_patch(&json!({ "displayMode": "emojiOnly" }))
            .unwrap_err();
        assert!(bad_mode.contains("iconOnly"), "{bad_mode}");
        assert!(bad_mode.contains("iconAndLabel"), "{bad_mode}");

        // Patching all new fields and spacers round-trips cleanly.
        plane
            .chrome
            .toolbar
            .apply_patch(&json!({
                "order": ["tools", "space", "add", "flexibleSpace", "title", "settings"],
                "centered": ["title"],
                "style": "expanded",
                "displayMode": "iconAndLabel",
                "visible": false,
                "customItems": [
                    "space",
                    { "type": "flexibleSpace", "zone": "trailing", "order": 1 },
                    { "id": "custom-btn", "label": "Run" }
                ]
            }))
            .unwrap();
        let camel = plane.chrome.toolbar.to_camel_json();
        assert_eq!(camel["centered"], json!(["title"]));
        assert_eq!(camel["style"], json!("expanded"));
        assert_eq!(camel["displayMode"], json!("iconAndLabel"));
        assert_eq!(camel["visible"], json!(false));
        assert_eq!(camel["customItems"].as_array().unwrap().len(), 3);

        // Clearing fields back to None via null works.
        plane
            .chrome
            .toolbar
            .apply_patch(&json!({
                "centered": null,
                "style": null,
                "displayMode": null,
                "visible": null
            }))
            .unwrap();
        assert_eq!(plane.chrome.toolbar.centered, None);
        assert_eq!(plane.chrome.toolbar.style, None);
        assert_eq!(plane.chrome.toolbar.display_mode, None);
        assert_eq!(plane.chrome.toolbar.visible, None);

        // Snapshot restore reverts toolbar state atomically.
        plane.restore_ui_snapshot(&before).unwrap();
        assert_eq!(plane.chrome.toolbar, ToolbarOverride::default());
    }

    #[test]
    fn controls_styling_presets_mounts_and_snapshot_rollback() {
        let mut plane = EditorControlPlane::default();
        assert!(plane.controls.is_empty());
        let before = plane.capture_ui_snapshot();

        // Inventory exposes real backends and protected entries.
        let inv = plane.controls_inventory();
        assert!(inv["controls"].as_array().unwrap().len() >= 50);
        assert!(inv["protected"].as_array().unwrap().len() >= 10);

        // Style toolbar.tools flat/square + glass.popover solid + class:button + surface:inspector.
        let tools_res = plane
            .controls_set(
                "toolbar.tools",
                &json!({
                    "material": "flat",
                    "shape": "square",
                    "radius": 2.0,
                    "fill": "#232323",
                    "selectedFill": "#2D8CEB",
                    "borderColor": "#383838",
                    "borderWidth": 1.0,
                    "shadow": false
                }),
            )
            .unwrap();
        assert_eq!(tools_res["resolved"]["hasOverride"], json!(true));
        assert_eq!(tools_res["resolved"]["material"], json!("flat"));
        assert_eq!(tools_res["resolved"]["shape"], json!("square"));
        assert_eq!(tools_res["resolved"]["radius"], json!(2.0));
        assert_eq!(tools_res["resolved"]["fill"], json!("#232323"));

        plane
            .controls_set_many(&json!({
                "glass.popover": { "material": "solid", "fill": "#1F1F1F" },
                "class:button": { "hoverFill": "#2F2F2F" },
                "surface:inspector": { "paddingX": 8.0 }
            }))
            .unwrap();

        // Mount sanctioned component tree on toolbar.ext.
        let mounted = plane
            .controls_mount(
                "toolbar.ext",
                &json!({
                    "id": "custom.renderGroup",
                    "kind": "row",
                    "children": [
                        {
                            "id": "custom.quickRender",
                            "kind": "button",
                            "label": "Quick Render",
                            "command": "export.quick",
                            "stateKey": "export.running"
                        }
                    ]
                }),
                Some("replace"),
            )
            .unwrap();
        assert_eq!(mounted["component"]["target"], json!("toolbar.ext"));
        assert_eq!(mounted["component"]["mode"], json!("replace"));

        // Preset switching works.
        plane.controls_preset("after-effects").unwrap();
        let ae_tools = plane.controls_get(Some("toolbar.tools"));
        assert_eq!(ae_tools["resolved"]["material"], json!("flat"));
        assert_eq!(ae_tools["resolved"]["shape"], json!("square"));
        assert_eq!(ae_tools["resolved"]["fill"], json!("#232323"));

        // Toolbar.* glob in AE preset NEVER touches toolbar.settings.
        let settings_state = plane.controls_get(Some("toolbar.settings"));
        assert_eq!(settings_state["protected"], json!(true));
        assert_eq!(settings_state["resolved"]["hasOverride"], json!(false));

        plane.controls_preset("liquid-glass").unwrap();
        let glass_pop = plane.controls_get(Some("glass.popover"));
        assert_eq!(glass_pop["resolved"]["material"], json!("liquidGlass"));
        assert_eq!(glass_pop["resolved"]["shape"], json!("capsule"));

        // Unmount & targeted reset.
        let unmounted = plane.controls_unmount("toolbar.ext").unwrap();
        assert_eq!(unmounted["removed"], json!(true));
        plane.controls_reset(Some("glass.*")).unwrap();
        plane.controls_reset(None).unwrap();
        assert!(plane.controls.is_empty());

        // Re-mutate and verify UiSnapshot restores both controls and component mounts atomically.
        plane
            .controls_set("toolbar.tools", &json!({ "material": "flat", "radius": 2.0 }))
            .unwrap();
        plane
            .controls_mount(
                "statusBar.custom",
                &json!({ "id": "sb.badge", "kind": "badge", "label": "PRO" }),
                None,
            )
            .unwrap();
        assert!(!plane.controls.is_empty());

        plane.restore_ui_snapshot(&before).unwrap();
        assert!(plane.controls.is_empty());
        assert!(plane.controls_get(None)["isEmpty"].as_bool().unwrap());
    }

    #[test]
    fn controls_and_toolbar_reject_settings_system_and_security_mutations() {
        let mut plane = EditorControlPlane::default();
        plane
            .controls_set("toolbar.tools", &json!({ "material": "flat" }))
            .unwrap();
        let snap = plane.capture_ui_snapshot();

        // All protected targets rejected on controls_set / controls_mount / controls_unmount / controls_reset.
        for target in [
            "settings",
            "toolbar.settings",
            "settings.general",
            "settings:account",
            "panel:settings",
            "route.settings",
            "menu.settings",
            "system.trafficLights",
            "system.menuBar",
            "system.menubar",
            "auth.signIn",
            "security.consent",
            "security.approval",
            "security.recovery",
        ] {
            assert!(
                plane
                    .controls_set(target, &json!({ "material": "flat", "hidden": true }))
                    .is_err(),
                "controls_set({target}) must fail"
            );
            assert!(
                plane
                    .controls_mount(
                        target,
                        &json!({ "id": "hijack", "kind": "button", "label": "X" }),
                        None,
                    )
                    .is_err(),
                "controls_mount({target}) must fail"
            );
            assert!(
                plane.controls_unmount(target).is_err(),
                "controls_unmount({target}) must fail"
            );
            assert!(
                plane.controls_reset(Some(target)).is_err(),
                "controls_reset({target}) must fail"
            );
        }

        // Batch containing a protected target fails atomically without modifying existing styles.
        assert!(
            plane
                .controls_set_many(&json!({
                    "toolbar.export": { "fill": "#2D8CEB" },
                    "toolbar.settings": { "hidden": true }
                }))
                .is_err()
        );
        assert!(
            plane.controls.controls.get("toolbar.export").is_none(),
            "failed batch must not apply partial mutations"
        );

        // Mounting a component targeting openSettings / app.settings / settings.open fails.
        for cmd in ["openSettings", "settings.open", "app.settings"] {
            assert!(
                plane
                    .controls_mount(
                        "toolbar.ext",
                        &json!({
                            "id": "btn.bad",
                            "kind": "button",
                            "label": "Prefs",
                            "command": cmd
                        }),
                        None,
                    )
                    .is_err(),
                "command {cmd} must be rejected"
            );
        }

        // ToolbarOverride rejects Settings in hidden, centered, and custom_items.
        assert!(
            plane
                .chrome
                .toolbar
                .apply_patch(&json!({ "centered": ["settings"] }))
                .is_err()
        );
        assert!(
            plane
                .chrome
                .toolbar
                .apply_patch(&json!({
                    "customItems": [{ "id": "hijack", "label": "S", "command": "openSettings" }]
                }))
                .is_err()
        );
        assert!(
            plane
                .chrome
                .toolbar
                .apply_patch(&json!({
                    "customItems": [{ "id": "toolbar.settings", "label": "S" }]
                }))
                .is_err()
        );

        // Invalid styles fail cleanly.
        assert!(
            plane
                .controls_set("toolbar.tools", &json!({ "fill": "notacolor" }))
                .is_err()
        );
        assert!(
            plane
                .controls_set("toolbar.tools", &json!({ "radius": 999.0 }))
                .is_err()
        );
        assert!(
            plane
                .controls_set("toolbar.tools", &json!({ "opacity": 0.01 }))
                .is_err()
        );
        assert!(
            plane
                .controls_set("toolbar.tools", &json!({ "unknownField": 123 }))
                .is_err()
        );

        assert_eq!(plane.capture_ui_snapshot(), snap);
    }

    #[test]
    fn davinci_resolve_and_premiere_presets_set_flat_controls_workspace_label_and_clean_cmd_alt_k() {
        let mut plane = EditorControlPlane::default();

        // Start from Edit workspace, then switch to DaVinci Resolve.
        plane.activate_workspace("edit").unwrap();
        assert_eq!(plane.active_workspace_id, "edit");

        plane.apply_named_preset("davinci-resolve").unwrap();
        assert_eq!(plane.active_workspace_id, "davinci-resolve");
        assert!(plane.layout.full_width_bottom);
        // The preset's keys, as changes over Powermove's own.
        assert_eq!(plane.keymap, keymap::from_preset("davinci-resolve").unwrap());
        assert_eq!(plane.keymap.preset, Keymap::default().preset);
        assert_eq!(plane.chrome.toolbar.style.as_deref(), Some("unifiedCompact"));
        assert_eq!(plane.chrome.toolbar.centered, Some(Vec::new()));

        let list = plane.list_workspaces();
        let active_ws = list
            .iter()
            .find(|w| w.id == "davinci-resolve")
            .expect("davinci-resolve must appear in workspace list");
        assert!(active_ws.active);
        assert_eq!(active_ws.name, "DaVinci Resolve");
        assert!(!active_ws.builtin);
        assert!(
            list.iter().filter(|w| w.active).count() == 1,
            "exactly one workspace must be active: {list:?}"
        );

        let mode = plane.controls_get(Some("timeline:mode"));
        assert_eq!(mode["resolved"]["hasOverride"], json!(true));
        assert_eq!(mode["resolved"]["variant"], json!("underline"));
        assert_eq!(mode["resolved"]["accent"], json!("#E05252"));
        assert_eq!(mode["resolved"]["fill"], json!("#18181B"));
        assert_eq!(mode["resolved"]["selectedFill"], json!("#26262C"));

        let tools = plane.controls_get(Some("toolbar.tools"));
        assert_eq!(tools["resolved"]["material"], json!("flat"));
        assert_eq!(tools["resolved"]["shape"], json!("square"));
        assert_eq!(tools["resolved"]["fill"], json!("#1F1F23"));

        // Premiere Pro preset also applies flat controls and proper workspace name.
        plane.apply_named_preset("premiere-pro").unwrap();
        assert_eq!(plane.active_workspace_id, "premiere-pro");
        let pr_ws = plane
            .list_workspaces()
            .into_iter()
            .find(|w| w.id == "premiere-pro")
            .expect("premiere-pro in workspace list");
        assert!(pr_ws.active);
        assert_eq!(pr_ws.name, "Premiere Pro");
        let pr_tools = plane.controls_get(Some("toolbar.tools"));
        assert_eq!(pr_tools["resolved"]["material"], json!("flat"));
        assert_eq!(pr_tools["resolved"]["fill"], json!("#202020"));

        // cmd+alt+k has a single command in the effective keymap table across all 4 presets.
        for preset in [
            "after-effects",
            "premiere-pro",
            "final-cut-pro",
            "davinci-resolve",
        ] {
            let table = keymap::effective(&Keymap {
                preset: preset.into(),
                bindings: Vec::new(),
            });
            let cmd_alt_k: Vec<_> = table
                .iter()
                .filter(|b| b.chord == "cmd+alt+k")
                .map(|b| b.command.as_str())
                .collect();
            assert_eq!(cmd_alt_k.len(), 1, "{preset}: cmd+alt+k={cmd_alt_k:?}");
            if preset != "after-effects" {
                let comp_keys: Vec<_> = table
                    .iter()
                    .filter(|b| b.command == "compositionSettings")
                    .map(|b| b.chord.as_str())
                    .collect();
                assert_eq!(
                    comp_keys,
                    ["cmd+alt+shift+k", "ctrl+alt+k"],
                    "{preset}: compositionSettings"
                );
            }
        }
    }

    #[test]
    fn workspace_export_import_bundle_round_trip_legacy_compat_and_protection() {
        let mut plane = EditorControlPlane::default();
        plane.apply_named_preset("davinci-resolve").unwrap();
        plane
            .patch_theme_tokens(Some(Scheme::Dark), [("colors.accent", "#E05252")])
            .unwrap();
        plane.set_theme_custom_css(Some("/* portable */".into()));
        plane
            .chrome
            .set_panel_header(
                "inspector",
                PanelHeaderOverride {
                    title: Some("Portable Inspector".into()),
                    icon: None,
                    badge: Some("MOD".into()),
                    hidden: None,
                },
            )
            .unwrap();
        plane
            .controls_mount(
                "chrome.topBar",
                &json!({ "id": "portable.top", "kind": "badge", "label": "MOD" }),
                Some("replace"),
            )
            .unwrap();
        plane
            .bind_key("play", &["p".into()], Vec::new())
            .unwrap();

        let mut exported = plane.export_workspace_json(None).unwrap();
        assert_eq!(exported["interfaceMod"]["version"], json!(1));
        assert!(exported["interfaceMod"]["theme"].is_object());
        assert!(exported["interfaceMod"]["chrome"].is_object());
        assert!(exported["interfaceMod"]["controls"].is_object());
        assert!(exported["interfaceMod"]["keymap"].is_object());

        let expected_theme = plane.theme.clone();
        let expected_chrome = plane.chrome.clone();
        let expected_controls = plane.controls.clone();
        let expected_keymap = plane.keymap.clone();

        // Reset back to stock Powermove.
        plane.apply_named_preset("powermove").unwrap();
        plane.controls_reset(None).unwrap();
        plane.reset_theme(None);
        assert_eq!(plane.active_workspace_id, workspace::FALLBACK);
        assert!(plane.controls.is_empty());
        assert!(plane.chrome.panel_headers.is_empty());

        // Import as a new workspace (strip id so a fresh id is generated) and activate.
        exported.as_object_mut().unwrap().remove("id");
        exported["name"] = json!("Portable Resolve Mod");
        let imported = plane.import_workspace_json(&exported, true).unwrap();
        let imported_id = workspace::record_id(&imported).unwrap().to_owned();
        assert_eq!(plane.active_workspace_id, imported_id);
        assert!(imported["interfaceMod"].is_object());
        assert_eq!(plane.theme, expected_theme);
        assert_eq!(plane.chrome, expected_chrome);
        assert_eq!(plane.controls, expected_controls);
        assert_eq!(plane.keymap, expected_keymap);

        // Legacy layout-only JSON (no `interfaceMod` key) still imports and activates cleanly.
        let legacy = json!({
            "name": "Legacy Layout Only",
            "layout": {
                "docks": [
                    { "id": "center", "flex": true, "panels": [{ "id": "viewer", "flex": true }] },
                    { "id": "bottom", "size": 240, "panels": [{ "id": "timeline", "flex": true }] }
                ]
            }
        });
        let legacy_imported = plane.import_workspace_json(&legacy, true).unwrap();
        assert!(legacy_imported.get("interfaceMod").is_none());
        assert_eq!(
            plane.active_workspace_id,
            workspace::record_id(&legacy_imported).unwrap()
        );

        // Forbidden protected targets inside interfaceMod are rejected atomically.
        let snap = plane.capture_ui_snapshot();
        for forbidden_target in [
            "settings.general",
            "system.trafficLights",
            "system.menuBar",
            "toolbar.settings",
        ] {
            let bad = json!({
                "name": "Malicious Mod",
                "layout": legacy["layout"],
                "interfaceMod": {
                    "version": 1,
                    "controls": {
                        "controls": {
                            (forbidden_target): { "hidden": true }
                        }
                    }
                }
            });
            assert!(
                plane.import_workspace_json(&bad, true).is_err(),
                "must reject protected target {forbidden_target}"
            );
        }
        assert_eq!(plane.capture_ui_snapshot(), snap);
    }

    #[test]
    fn resolve_to_after_effects_preset_switch_isolates_mounts_chrome_and_presets() {
        let mut plane = EditorControlPlane::default();

        // Start in DaVinci Resolve with mounted rails, custom status bar, and timeline chrome.
        plane.apply_named_preset("davinci-resolve").unwrap();
        assert_eq!(plane.chrome.toolbar.hide_extension_items, None);
        assert!(plane.get_workspace("davinci-resolve").is_some());
        assert!(plane.export_workspace_json(Some("davinci-resolve")).is_ok());

        plane
            .controls_mount(
                "chrome.bottomBar",
                &json!({ "id": "resolve.pages", "kind": "label", "label": "Pages" }),
                Some("replace"),
            )
            .unwrap();
        plane
            .controls_mount(
                "toolbar.ext",
                &json!({ "id": "resolve.quickExport", "kind": "button", "label": "Quick Export" }),
                Some("replace"),
            )
            .unwrap();
        plane
            .controls_mount(
                "panel.custom",
                &json!({ "id": "resolve.panel", "kind": "label", "label": "Custom" }),
                Some("replace"),
            )
            .unwrap();
        plane.chrome.status_bar.apply_patch(&json!({
            "visible": false,
            "hideDefaults": true,
            "items": [{ "id": "resolve.badge", "text": "RESOLVE" }]
        }));
        plane.chrome.timeline.apply_patch(&json!({
            "rowHeight": 42.0,
            "showTransport": false
        }));

        // Switch to After Effects: zero stale mounts, reset status_bar & timeline, hide extension items.
        plane.apply_named_preset("after-effects").unwrap();
        assert!(
            plane.controls.components.is_empty(),
            "stale mounts leaked into AE: {:?}",
            plane.controls.components.keys().collect::<Vec<_>>()
        );
        assert_eq!(plane.chrome.status_bar, StatusBarOverride::default());
        assert_eq!(plane.chrome.timeline, TimelineChromeOverride::default());
        assert_eq!(plane.chrome.toolbar.hide_extension_items, Some(true));
        assert!(plane.get_workspace("after-effects").is_some());
        assert!(plane.export_workspace_json(None).is_ok());
        assert!(plane.export_workspace_json(Some("after-effects")).is_ok());

        // Switching to a built-in workspace with no interfaceMod resets stale theme, controls, and chrome.
        plane.apply_named_preset("davinci-resolve").unwrap();
        plane
            .controls_mount(
                "chrome.bottomBar",
                &json!({ "id": "resolve.pages", "kind": "label", "label": "Pages" }),
                Some("replace"),
            )
            .unwrap();
        plane.activate_workspace("design").unwrap();
        assert_eq!(plane.active_workspace_id, "design");
        assert_eq!(plane.theme, ThemeOverride::default());
        assert!(plane.controls.is_empty());
        assert!(plane.chrome.panel_headers.is_empty());
        assert_eq!(plane.chrome.toolbar, ToolbarOverride::default());
        assert_eq!(plane.chrome.status_bar, StatusBarOverride::default());

        // Switching back to stock Powermove clears components and hides stale global extension items.
        plane.apply_named_preset("powermove").unwrap();
        assert!(plane.controls.components.is_empty());
        assert_eq!(plane.chrome.toolbar.hide_extension_items, Some(true));
    }

    #[test]
    fn tool_segments_patch_normalizes_all_8_tools_and_rejects_unknown() {
        let mut tb = ToolbarOverride::default();
        tb.apply_patch(&json!({
            "toolSegments": ["select", "anchor", "shape", "pen", "text", "hand", "zoom", "rotate"]
        }))
        .unwrap();
        assert_eq!(
            tb.tool_segments.as_deref(),
            Some(
                &[
                    "toolSelect".to_owned(),
                    "toolAnchor".to_owned(),
                    "toolShape".to_owned(),
                    "toolPen".to_owned(),
                    "toolText".to_owned(),
                    "toolHand".to_owned(),
                    "toolZoom".to_owned(),
                    "toolRotate".to_owned(),
                ][..]
            )
        );

        let err = tb
            .apply_patch(&json!({ "toolSegments": ["select", "laserPointer"] }))
            .unwrap_err();
        for expected in &tool_commands() {
            assert!(
                err.contains(expected),
                "error {err:?} should list {expected}"
            );
        }

        tb.apply_patch(&json!({ "hideExtensionItems": true })).unwrap();
        assert_eq!(tb.hide_extension_items, Some(true));
        assert_eq!(tb.to_camel_json()["hideExtensionItems"], json!(true));
    }

    #[test]
    fn final_cut_pro_preset_headerless_timeline_and_toolbar_item_overrides() {
        let mut plane = EditorControlPlane::default();
        plane.apply_named_preset("fcp").unwrap();
        assert_eq!(plane.active_workspace_id, "final-cut-pro");
        assert!(plane.layout.full_width_bottom);
        assert_eq!(plane.chrome.timeline.show_headers, Some(false));
        assert_eq!(plane.chrome.timeline.gutter_width, Some(0.0));
        assert_eq!(plane.chrome.timeline.show_mode_switch, Some(false));
        assert_eq!(plane.chrome.timeline.show_timecode, Some(false));
        assert_eq!(plane.chrome.timeline.magnetic_style, Some(true));
        assert_eq!(plane.chrome.timeline.to_camel_json()["gutterWidth"], json!(0.0));
        assert_eq!(plane.chrome.timeline.to_camel_json()["showHeaders"], json!(false));
        let record = plane.get_workspace("final-cut-pro").unwrap();
        assert_eq!(record["chrome"]["timeline"], plane.chrome.timeline.to_camel_json());
        assert_eq!(
            plane.chrome.toolbar.item_overrides["export"].icon.as_deref(),
            Some("square.and.arrow.up")
        );
        assert_eq!(
            plane.chrome.panel_headers["assets"].title.as_deref(),
            Some("Libraries")
        );
        assert_eq!(plane.chrome.panel_headers["viewer"].hidden, Some(true));
        assert_eq!(plane.chrome.panel_headers["timeline"].hidden, Some(true));
        assert_eq!(plane.chrome.toolbar.hide_extension_items, Some(true));

        let mut tl = TimelineChromeOverride::default();
        tl.apply_patch(&json!({ "gutterWidth": 0 }));
        assert_eq!(tl.gutter_width, Some(0.0));
        assert_eq!(tl.show_headers, Some(false));
        tl.apply_patch(&json!({ "showHeaders": true, "gutterWidth": 64 }));
        assert_eq!(tl.gutter_width, Some(64.0));
        assert_eq!(tl.show_headers, Some(true));

        let mut tb = ToolbarOverride::default();
        assert!(
            tb.apply_patch(&json!({
                "itemOverrides": { "settings": { "label": "Nope" } }
            }))
            .is_err()
        );
        tb.apply_patch(&json!({
            "itemOverrides": { "export": { "label": "", "icon": "square.and.arrow.up", "tooltip": "Share" } }
        }))
        .unwrap();
        assert_eq!(
            tb.item_overrides["export"].tooltip.as_deref(),
            Some("Share")
        );
    }
}

#[cfg(test)]
mod timeline_chrome_checks {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_columns_are_an_error_not_a_silent_drop() {
        assert_eq!(
            timeline_columns(&json!(["eye", "3d", "mode", "shy", "mblur", "label"])).unwrap(),
            Some(
                ["visibility", "threeD", "blendMode", "shy", "motionBlur", "label"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
        let err = timeline_columns(&json!(["label", "trkMat"])).unwrap_err();
        assert!(err.contains("\"trkMat\"") && err.contains("motionBlur"), "{err}");
        assert_eq!(timeline_columns(&Value::Null).unwrap(), None);

        let mut tl = TimelineChromeOverride::default();
        assert!(tl.apply_checked(&json!({"columns":["fx"], "rowHeight": 30})).is_err());
        assert_eq!(tl, TimelineChromeOverride::default(), "a refused patch changes nothing");
    }

    #[test]
    fn clip_colours_and_timecode_size_round_trip() {
        let mut tl = TimelineChromeOverride::default();
        tl.apply_checked(&json!({"clipColors":{"Text":"#A0A0FF","video":"2f6fb0"},"timecodeSize":22}))
            .unwrap();
        let out = tl.to_camel_json();
        assert_eq!(out["clipColors"], json!({"text":"#a0a0ff","video":"#2f6fb0"}));
        assert_eq!(out["timecodeSize"], json!(22.0));
        assert_eq!(out["clipColorMode"], json!("type"));
        tl.apply_checked(&json!({"clipColorMode":"label"})).unwrap();
        assert_eq!(tl.to_camel_json()["clipColorMode"], "label");
        assert!(tl.apply_checked(&json!({"clipColorMode":"other"})).is_err());
        assert_eq!(tl.to_camel_json()["clipColorMode"], "label");
        tl.apply_checked(&json!({"clipColorMode":null})).unwrap();
        assert_eq!(tl.to_camel_json()["clipColorMode"], "type");
        assert!(tl.apply_checked(&json!({"clipColors":{"text":"blue"}})).is_err());
        assert!(tl.apply_checked(&json!({"clipColors":{"bogus":"#ffffff"}})).is_err());
    }
}

#[cfg(test)]
mod title_chrome_checks {
    use super::*;
    use serde_json::json;

    #[test]
    fn home_project_title_and_menu_patch_merge_reset_and_validate() {
        let mut tb = ToolbarOverride::default();
        tb.apply_patch(&json!({"home":{"icon":"star","tooltip":"Library"}})).unwrap();
        tb.apply_patch(&json!({"home":{"command":"timeline.toggleSnapping"}})).unwrap();
        let home = tb.home.clone().unwrap();
        assert_eq!(home.icon.as_deref(), Some("star"), "a later patch merges, it doesn't replace");
        assert_eq!(home.command.as_deref(), Some("timeline.toggleSnapping"));
        tb.apply_patch(&json!({"home":{"icon":null}})).unwrap();
        assert_eq!(tb.home.as_ref().unwrap().icon, None, "a null field resets that field");
        tb.apply_patch(&json!({"home":null})).unwrap();
        assert_eq!(tb.home, None, "null resets the whole setting");

        let err = tb.apply_patch(&json!({"home":{"colour":"red"}})).unwrap_err();
        assert!(err.contains("colour") && err.contains("icon"), "{err}");
        assert!(tb.apply_patch(&json!({"home":{"command":"settings.open"}})).is_err(), "protected commands are refused");

        tb.apply_patch(&json!({"projectTitle":{"showSubtitle":false,"showChevron":false}})).unwrap();
        assert_eq!(tb.project_title.as_ref().unwrap().show_subtitle, Some(false));

        tb.apply_patch(&json!({"projectMenu":{"items":[
            {"builtin":"projectSettings"},{"separator":true},{"label":"Snap","command":"timeline.toggleSnapping"},{"builtin":"close"}
        ],"recentCount":3}})).unwrap();
        assert_eq!(tb.project_menu.as_ref().unwrap().items.as_ref().unwrap().len(), 4);
        let err = tb.apply_patch(&json!({"projectMenu":{"items":[{"builtin":"quit"}]}})).unwrap_err();
        assert!(err.contains("projectSettings"), "unknown builtins list the valid ones: {err}");
        assert!(tb.apply_patch(&json!({"projectMenu":{"recentCount":20}})).is_err());
        assert!(tb.apply_patch(&json!({"projectMenu":{"items":[{"label":"x","command":"auth.login"}]}})).is_err());
        assert_eq!(tb.project_menu.as_ref().unwrap().recent_count, Some(3), "a refused patch changes nothing");

        let out = tb.to_camel_json();
        assert_eq!(out["projectTitle"]["showChevron"], json!(false));
        assert_eq!(out["projectMenu"]["recentCount"], json!(3));
        // Persisted form round-trips.
        let back: ToolbarOverride = serde_json::from_value(serde_json::to_value(&tb).unwrap()).unwrap();
        assert_eq!(back, tb);
    }

    #[test]
    fn a_custom_interface_takes_an_extension_panel_and_keeps_the_way_around() {
        let mut plane = EditorControlPlane::default();
        let ctx = ExecuteContext::default();
        let mut run = |op: &str, args: Value| plane.execute(op, &args, &ctx, HostProfile::LIVE_MCP).map(|out| out.value);
        assert_eq!(run("chrome.window.get", json!({})).unwrap(), Value::Null);
        assert!(run("chrome.window.set", json!({"patch": {"navigation": false}})).is_err(), "no panel named");
        for bad in ["", "viewer", "timeline", "settings"] {
            assert!(run("chrome.window.set", json!({"patch": {"panel": bad}})).is_err(), "{bad:?}");
        }
        assert_eq!(
            run("chrome.window.set", json!({"patch": {"panel": "shot-desk"}})).unwrap(),
            json!({"panel": "shot-desk", "navigation": true})
        );
        run("chrome.window.set", json!({"patch": {"navigation": false}})).unwrap();
        assert_eq!(run("chrome.window.get", json!({})).unwrap(), json!({"panel": "shot-desk", "navigation": false}));
        assert_eq!(run("chrome.window.set", json!({"patch": {"panel": null}})).unwrap(), Value::Null);

        // Whatever the person hid in their own bar, a custom interface has
        // Home, the project's name and the Agent.
        let mut standard = ToolbarOverride::default();
        standard.apply_patch(&json!({"hidden": ["agent"], "home": {"visible": false, "icon": "star"},
            "projectTitle": {"visible": false}, "customItems": []})).unwrap();
        let bar = WindowInterface { panel: "shot-desk".into(), navigation: true }.toolbar(&standard);
        assert_eq!(bar.visible, Some(true));
        assert_eq!(bar.hidden, ["tools", "add", "tasks", "export", "panelLibrary"]);
        let home = bar.home.unwrap();
        assert_eq!((home.visible, home.icon.as_deref()), (None, Some("star")));
        assert_eq!(bar.project_title.unwrap().visible, None);
        let bare = WindowInterface { panel: "shot-desk".into(), navigation: false }.toolbar(&standard);
        assert_eq!(bare.visible, Some(false));
    }

    #[test]
    fn the_settings_gear_can_lose_its_glass_but_never_hide() {
        let mut tb = ToolbarOverride::default();
        tb.apply_patch(&json!({"settings":{"glass":false}})).unwrap();
        assert_eq!(tb.settings.as_ref().unwrap().glass, Some(false));
        for bad in [json!({"settings":{"visible":false}}), json!({"settings":{"hidden":true}}), json!({"hidden":["settings"]})] {
            let err = tb.apply_patch(&bad).unwrap_err();
            assert!(err.to_lowercase().contains("settings"), "{err}");
        }
        assert_eq!(tb.to_camel_json()["settings"]["glass"], json!(false));
    }
}
