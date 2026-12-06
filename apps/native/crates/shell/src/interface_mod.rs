//! Durable persistence for Powermove's live UI modifications (theme,
//! chrome overrides, control styles / component mounts, and keymap).
//! Persisted beside `session.json` as `interface-mod.json` when a window
//! session path exists, and embedded inside portable workspace bundles.
use crate::{
    control_plane::{EditorChromeState, EditorControlPlane},
    keymap::{self, Keymap},
};
use pm_design::{Accessibility, ControlStyleRegistry, Scheme, ThemeOverride};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Current schema version for [`PersistedInterfaceMod`].
pub const INTERFACE_MOD_VERSION: u32 = 1;

/// Alias for [`EditorChromeState`] representing persisted chrome overrides.
pub type ChromeOverrides = EditorChromeState;

fn default_version() -> u32 {
    INTERFACE_MOD_VERSION
}

/// Versioned durable snapshot of all user/agent interface customizations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedInterfaceMod {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeOverride>,
    #[serde(default)]
    pub chrome: ChromeOverrides,
    #[serde(default)]
    pub controls: ControlStyleRegistry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keymap: Option<Value>,
    /// Saved payloads for interface mods temporarily toggled off in Settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspended_mods: BTreeMap<String, Value>,
    /// Optional friendly studio name (e.g. "My Resolve × AE Studio").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub studio_name: Option<String>,
    /// Per-window state from before the first interface change. The app owns
    /// the opaque non-shell portion (kernel and extension state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<InterfaceBaseline>,
}

/// Only interface state, never the person's editing tool or viewer/playhead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InterfaceBaseline {
    pub plane: EditorControlPlane,
    #[serde(default)]
    pub app: Value,
    #[serde(default)]
    pub studio_name: Option<String>,
}

impl InterfaceBaseline {
    pub fn new(mut plane: EditorControlPlane, app: Value, studio_name: Option<String>) -> Self {
        // These fields belong to the editing session, not the interface mod.
        plane.active_tool = "toolSelect".into();
        plane.active_shape_variant = "rect".into();
        Self { plane, app, studio_name }
    }

    pub fn shell_changes(&self, plane: &EditorControlPlane) -> Vec<&'static str> {
        let before = &self.plane;
        let mut parts = Vec::new();
        if before.theme != plane.theme { parts.push("theme"); }
        if before.chrome.toolbar != plane.chrome.toolbar { parts.push("toolbar"); }
        if before.chrome.status_bar != plane.chrome.status_bar { parts.push("status bar"); }
        if before.chrome.panel_headers != plane.chrome.panel_headers { parts.push("panel headers"); }
        if before.chrome.timeline != plane.chrome.timeline { parts.push("timeline"); }
        if before.controls != plane.controls { parts.push("controls"); }
        if before.keymap != plane.keymap { parts.push("shortcuts"); }
        if before.layout != plane.layout || before.maximized_panel != plane.maximized_panel
            || before.chrome.floating_panels != plane.chrome.floating_panels
            || before.active_workspace_id != plane.active_workspace_id
            || before.workspaces != plane.workspaces || before.workspace_trash != plane.workspace_trash
            || before.default_workspace_id != plane.default_workspace_id
        {
            parts.push("layout");
        }
        parts
    }
}

impl Default for PersistedInterfaceMod {
    fn default() -> Self {
        Self {
            version: INTERFACE_MOD_VERSION,
            theme: None,
            chrome: ChromeOverrides::default(),
            controls: ControlStyleRegistry::default(),
            keymap: None,
            suspended_mods: BTreeMap::new(),
            studio_name: None,
            baseline: None,
        }
    }
}

impl PersistedInterfaceMod {
    /// Returns the `interface-mod.json` path stored beside `session_path`.
    pub fn path_for_session(session_path: &Path) -> PathBuf {
        session_path.with_file_name("interface-mod.json")
    }

    /// Captures the live control plane's interface mod state for disk
    /// persistence. Stock theme/keymap stay `None` when unmodified unless
    /// explicitly set so resetting to stock persists cleanly.
    pub fn from_control_plane(plane: &EditorControlPlane) -> Self {
        let theme = (plane.theme != ThemeOverride::default()).then(|| plane.theme.clone());
        let keymap = (plane.keymap != Keymap::default()).then(|| keymap::to_value(&plane.keymap));
        Self {
            version: INTERFACE_MOD_VERSION,
            theme,
            chrome: plane.chrome.clone(),
            controls: plane.controls.clone(),
            keymap,
            suspended_mods: BTreeMap::new(),
            studio_name: None,
            baseline: None,
        }
    }

    /// Captures the full interface mod bundle (including explicit `theme` and
    /// `keymap` fields) for portable workspace export.
    pub fn for_export(plane: &EditorControlPlane) -> Self {
        Self {
            version: INTERFACE_MOD_VERSION,
            theme: Some(plane.theme.clone()),
            chrome: plane.chrome.clone(),
            controls: plane.controls.clone(),
            keymap: Some(keymap::to_value(&plane.keymap)),
            suspended_mods: BTreeMap::new(),
            studio_name: None,
            baseline: None,
        }
    }

    /// Validates version, theme tokens, chrome overrides, control styles /
    /// protected targets, and keymap syntax before hydrating or importing.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != INTERFACE_MOD_VERSION {
            return Err(format!(
                "Unsupported interfaceMod version: {} (expected {INTERFACE_MOD_VERSION})",
                self.version
            ));
        }
        if let Some(theme) = &self.theme {
            if let Some(mode) = theme.mode.as_deref() {
                let mut check = ThemeOverride::default();
                check.set_mode(Some(mode)).map_err(|e| e.0)?;
            }
            theme
                .resolve(Scheme::Dark, Accessibility::default())
                .map_err(|e| e.0)?;
            theme
                .resolve(Scheme::Light, Accessibility::default())
                .map_err(|e| e.0)?;
        }
        self.chrome.validate()?;
        self.controls.validate()?;
        if let Some(baseline) = &self.baseline {
            baseline.plane.layout.validate().map_err(|err| err.to_string())?;
            Self::from_control_plane(&baseline.plane).validate()?;
        }
        if let Some(km_val) = &self.keymap {
            keymap::parse(km_val)?;
        }
        Ok(())
    }

    /// Atomically writes this bundle to `path` via a sibling temp file +
    /// `sync_all` + `rename`.
    pub fn save_atomic(&self, path: &Path) -> std::io::Result<()> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("interface-mod.json"),
            std::process::id(),
            seq
        );
        let tmp_path = path.with_file_name(tmp_name);
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let write_result = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    /// Resiliently loads and validates `interface-mod.json`. Returns `None`
    /// silently when missing and logs a warning on malformed/invalid files.
    pub fn load(path: &Path) -> Option<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => {
                eprintln!(
                    "Warning: could not read interface mod at {}: {err}",
                    path.display()
                );
                return None;
            }
        };
        let parsed: Self = match serde_json::from_slice(&bytes) {
            Ok(parsed) => parsed,
            Err(err) => {
                eprintln!(
                    "Warning: ignoring malformed interface mod at {}: {err}",
                    path.display()
                );
                return None;
            }
        };
        if let Err(err) = parsed.validate() {
            eprintln!(
                "Warning: ignoring invalid interface mod at {}: {err}",
                path.display()
            );
            return None;
        }
        Some(parsed)
    }
}

/// Infers a friendly studio name from the active workspace, accent, and chrome state.
pub fn infer_studio_name(
    explicit: Option<&str>,
    workspace_name: &str,
    accent_hex: &str,
    has_bottom_rail: bool,
    has_left_rail: bool,
    flat_chrome: bool,
) -> String {
    if let Some(name) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    let ws_lower = workspace_name.to_ascii_lowercase();
    if ws_lower.contains("resolve") || accent_hex.eq_ignore_ascii_case("#E64B3D") || has_bottom_rail {
        return "DaVinci Resolve Studio".into();
    }
    if ws_lower.contains("after") || accent_hex.eq_ignore_ascii_case("#2D8CEB") {
        return "After Effects Studio".into();
    }
    if ws_lower.contains("premiere") || accent_hex.eq_ignore_ascii_case("#4F7FFF") {
        return "Premiere Pro Studio".into();
    }
    if ws_lower.contains("blender") || has_left_rail {
        return "Blender Studio".into();
    }
    if ws_lower.contains("capcut") || accent_hex.eq_ignore_ascii_case("#00C4CC") {
        return "CapCut Minimal".into();
    }
    if ws_lower.contains("final-cut") || ws_lower.contains("final cut") || accent_hex.eq_ignore_ascii_case("#0A84FF") {
        return "Final Cut Pro Studio".into();
    }
    if flat_chrome {
        return if !workspace_name.is_empty() && !ws_lower.eq("default") {
            format!("{workspace_name} Studio")
        } else {
            "Custom Interface Mod".into()
        };
    }
    "Default Powermove".into()
}

/// Builds the live Settings › Mods & Extensions snapshot from editor state.
pub fn build_interface_mods_fact(
    plane: &EditorControlPlane,
    tokens: &pm_design::Tokens,
    workspace_name: &str,
    studio_name: Option<&str>,
    suspended: &BTreeMap<String, Value>,
    revision: u64,
) -> Value {
    build_interface_mods_fact_with_baseline(plane, tokens, workspace_name, studio_name, suspended, revision, None, &[])
}

/// App-aware variant: a layout-only or extension-only mod is also switchable.
pub fn build_interface_mods_fact_with_baseline(
    plane: &EditorControlPlane,
    tokens: &pm_design::Tokens,
    workspace_name: &str,
    studio_name: Option<&str>,
    suspended: &BTreeMap<String, Value>,
    revision: u64,
    baseline: Option<&InterfaceBaseline>,
    app_changes: &[String],
) -> Value {
    let hex = |c: u32| format!("#{:06X}", c & 0x00FF_FFFF);
    let accent = hex(tokens.colors.accent);
    let window_bg = hex(tokens.colors.window);
    let panel_bg = hex(tokens.colors.panel);
    let has_theme = plane.theme != ThemeOverride::default();
    let has_toolbar = {
        let mut tb = plane.chrome.toolbar.clone();
        tb.hide_extension_items = None;
        !tb.is_empty()
    };
    let has_bottom_rail = plane.controls.components.contains_key("chrome.bottomBar");
    let has_top_rail = plane.controls.components.contains_key("chrome.topBar");
    let has_left_rail = plane.controls.components.contains_key("chrome.leftRail");
    let has_right_rail = plane.controls.components.contains_key("chrome.rightRail");
    let has_mode_tabs = plane.controls.controls.contains_key("timeline:mode");
    let has_controls = !plane.controls.controls.is_empty() || !plane.controls.components.is_empty();
    let has_timeline = !plane.chrome.timeline.is_empty();
    let has_status_bar = plane.chrome.status_bar != crate::control_plane::StatusBarOverride::default();
    let has_headers = !plane.chrome.panel_headers.is_empty();
    let flat_chrome_active = has_theme || has_toolbar || has_controls;
    let has_shortcuts = plane.keymap != Keymap::default();
    let studio_active = if let Some(baseline) = baseline {
        !baseline.shell_changes(plane).is_empty() || !app_changes.is_empty()
    } else {
        !app_changes.is_empty() || (!suspended.contains_key("mod.studio")
            && (flat_chrome_active || has_timeline || has_status_bar || has_headers || has_shortcuts))
    };

    let active_name = infer_studio_name(
        studio_name,
        workspace_name,
        &accent,
        has_bottom_rail,
        has_left_rail,
        studio_active,
    );

    let mut parts: Vec<&str> = Vec::new();
    if has_theme {
        parts.push("theme");
    }
    if has_toolbar || has_top_rail {
        parts.push("toolbar");
    }
    if has_bottom_rail || has_left_rail || has_right_rail {
        parts.push("page rail");
    }
    if has_mode_tabs || has_controls {
        parts.push("controls");
    }
    if has_timeline {
        parts.push("timeline");
    }
    if has_status_bar {
        parts.push("status bar");
    }
    if has_headers {
        parts.push("panel headers");
    }
    if has_shortcuts { parts.push("shortcuts"); }
    if let Some(baseline) = baseline {
        parts = baseline.shell_changes(plane);
    }
    for part in app_changes {
        if !parts.contains(&part.as_str()) {
            parts.push(part.as_str());
        }
    }
    let summary = if parts.is_empty() {
        "Default Powermove appearance".to_owned()
    } else {
        let mut s = parts.join(", ");
        if let Some(first) = s.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        s
    };

    let mut mods: Vec<Value> = Vec::new();
    if studio_active {
        mods.push(json!({
            "id": "mod.studio",
            "name": active_name,
            "subtitle": summary,
            "kind": "chrome",
            "enabled": true,
            "preview": {
                "accent": accent,
                "windowBg": window_bg,
                "panelBg": panel_bg,
                "radius": tokens.metrics.control_radius,
            }
        }));
    } else if let Some(saved) = suspended.get("mod.studio") {
        let saved_name = saved["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Saved Interface Mod");
        let saved_sub = saved["subtitle"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Turn on to restore saved interface");
        mods.push(json!({
            "id": "mod.studio",
            "name": saved_name,
            "subtitle": saved_sub,
            "kind": "chrome",
            "enabled": false,
            "preview": {
                "accent": accent,
                "windowBg": window_bg,
                "panelBg": panel_bg,
            }
        }));
    }

    let has_mods = studio_active;
    let active_subtitle = if studio_active {
        summary
    } else {
        "Default Powermove appearance".into()
    };

    json!({
        "revision": revision,
        "activeName": active_name,
        "activeSubtitle": active_subtitle,
        "hasMods": has_mods,
        "accent": accent,
        "windowBg": window_bg,
        "panelBg": panel_bg,
        "flatChrome": flat_chrome_active,
        "mods": mods,
    })
}

/// Builds a live blended `PersistedInterfaceMod` from the Onboarding multi-select
/// editor choices (e.g. `["davinci-resolve", "after-effects"]`).
pub fn build_onboarding_blend(apps: &[String], _note: &str) -> (PersistedInterfaceMod, String) {
    use pm_design::{ControlStyle, UiComponentSpec, UiMountMode};

    let has = |id: &str| apps.iter().any(|a| a.eq_ignore_ascii_case(id));
    let mut labels: Vec<&str> = Vec::new();
    for (id, short) in [
        ("davinci-resolve", "Resolve"),
        ("after-effects", "After Effects"),
        ("premiere-pro", "Premiere Pro"),
        ("blender", "Blender"),
        ("capcut", "CapCut"),
        ("final-cut-pro", "Final Cut Pro"),
    ] {
        if has(id) {
            labels.push(short);
        }
    }
    if labels.is_empty() {
        return (PersistedInterfaceMod::default(), "default".into());
    }
    let studio_name = if labels.len() == 1 {
        format!("{} Studio", labels[0])
    } else {
        labels.join(" × ")
    };

    let primary = apps.first().map(String::as_str).unwrap_or("default");
    let mut controls = ControlStyleRegistry::default();
    let mut theme = ThemeOverride::default();
    let mut chrome = ChromeOverrides::default();

    // Base theme + controls from primary app (Resolve / AE / Premiere / Blender / CapCut / FCP).
    match primary {
        "davinci-resolve" => {
            let _ = controls.apply_preset("davinci-resolve");
            theme = ThemeOverride::davinci_resolve_preset();
        }
        "after-effects" => {
            let _ = controls.apply_preset("after-effects");
            theme = ThemeOverride::after_effects_preset();
        }
        "premiere-pro" => {
            let _ = controls.apply_preset("premiere-pro");
            theme = ThemeOverride::premiere_pro_preset();
        }
        "blender" => {
            let _ = controls.apply_preset("blender");
            theme.mode = Some("dark".into());
            let _ = theme.patch_tokens(
                Some(Scheme::Dark),
                [
                    ("colors.window", "#1D1D1D"),
                    ("colors.panel", "#303030"),
                    ("colors.panel_secondary", "#262626"),
                    ("colors.accent", "#E87D0D"),
                    ("metrics.panel_radius", "4"),
                    ("metrics.control_radius", "3"),
                    ("metrics.gap", "2"),
                ],
            );
        }
        "capcut" => {
            let _ = controls.apply_preset("capcut");
            theme.mode = Some("dark".into());
            let _ = theme.patch_tokens(
                Some(Scheme::Dark),
                [
                    ("colors.window", "#121215"),
                    ("colors.panel", "#1C1C21"),
                    ("colors.accent", "#00C4CC"),
                    ("metrics.panel_radius", "8"),
                    ("metrics.control_radius", "6"),
                ],
            );
        }
        "final-cut-pro" | "fcp" | "fcpx" => {
            let _ = controls.apply_preset("final-cut-pro");
            theme = ThemeOverride::final_cut_pro_preset();
            chrome.toolbar.hidden = vec!["tools".into(), "add".into()];
            chrome.toolbar.style = Some("unifiedCompact".into());
            chrome.toolbar.centered = Some(Vec::new());
            chrome.toolbar.item_overrides.insert(
                "export".into(),
                crate::control_plane::ToolbarItemOverride {
                    label: Some(String::new()),
                    icon: Some("square.and.arrow.up".into()),
                    tooltip: Some("Share".into()),
                    badge: None,
                    hidden: None,
                },
            );
            chrome.panel_headers.insert(
                "assets".into(),
                crate::control_plane::PanelHeaderOverride {
                    title: Some("Libraries".into()),
                    ..Default::default()
                },
            );
            chrome.panel_headers.insert(
                "timeline".into(),
                crate::control_plane::PanelHeaderOverride {
                    hidden: Some(true),
                    ..Default::default()
                },
            );
            chrome.panel_headers.insert(
                "viewer".into(),
                crate::control_plane::PanelHeaderOverride {
                    hidden: Some(true),
                    ..Default::default()
                },
            );
            chrome.timeline.gutter_width = Some(0.0);
            chrome.timeline.show_headers = Some(false);
            chrome.timeline.show_mode_switch = Some(false);
            chrome.timeline.show_timecode = Some(false);
            chrome.timeline.show_transport = Some(false);
            chrome.timeline.show_comp_tabs = Some(false);
            chrome.timeline.magnetic_style = Some(true);
        }
        _ => {
            theme.mode = Some("dark".into());
        }
    }

    // Add DaVinci Resolve bottom page switcher rail if Resolve is in the blend.
    if has("davinci-resolve") {
        let spec_json = json!({
            "kind": "tabBar",
            "id": "resolve-page-bar",
            "label": "Workspace Pages",
            "options": [
                { "id": "media", "label": "Media", "icon": "photo.on.rectangle", "command": "workspace.activate" },
                { "id": "cut", "label": "Cut", "icon": "scissors", "command": "workspace.activate" },
                { "id": "edit", "label": "Edit", "icon": "film", "command": "workspace.activate", "active": true },
                { "id": "fusion", "label": "Fusion", "icon": "sparkles", "command": "workspace.activate" },
                { "id": "color", "label": "Color", "icon": "paintpalette", "command": "workspace.activate" },
                { "id": "deliver", "label": "Deliver", "icon": "paperplane", "command": "export" }
            ]
        });
        if let Ok(spec) = serde_json::from_value::<UiComponentSpec>(spec_json) {
            let _ = controls.mount("chrome.bottomBar", UiMountMode::Replace, spec);
        }
        chrome.status_bar.visible = Some(false);
    } else {
        chrome.toolbar.hide_extension_items = Some(true);
    }

    // Add Blender left tool rail if Blender is in the blend.
    if has("blender") {
        let spec_json = json!({
            "kind": "column",
            "id": "blender-left-rail",
            "label": "Tools",
            "children": [
                { "kind": "iconButton", "id": "rail-tool-select", "label": "Select", "icon": "cursorarrow", "command": "toolSelect" },
                { "kind": "iconButton", "id": "rail-tool-transform", "label": "Transform", "icon": "arrow.up.and.down.and.arrow.left.and.right", "command": "toolTransform" },
                { "kind": "iconButton", "id": "rail-tool-shape", "label": "Shape", "icon": "square.on.circle", "command": "toolShape" },
                { "kind": "iconButton", "id": "rail-tool-pen", "label": "Pen", "icon": "pencil.tip", "command": "toolPen" },
                { "kind": "iconButton", "id": "rail-tool-text", "label": "Text", "icon": "textformat", "command": "toolText" }
            ]
        });
        if let Ok(spec) = serde_json::from_value::<UiComponentSpec>(spec_json) {
            let _ = controls.mount("chrome.leftRail", UiMountMode::Replace, spec);
        }
    }

    // Flat underline mode tabs for Resolve / After Effects / Premiere Pro.
    if has("davinci-resolve") || has("after-effects") || has("premiere-pro") {
        controls.controls.insert(
            "timeline:mode".into(),
            ControlStyle {
                variant: Some("underline".into()),
                radius: Some(0.0),
                ..Default::default()
            },
        );
    }

    // Keymap priority: AE > Premiere > Resolve > FCP.
    let keymap_preset = if has("after-effects") {
        Some("after-effects")
    } else if has("premiere-pro") {
        Some("premiere-pro")
    } else if has("davinci-resolve") {
        Some("davinci-resolve")
    } else if has("final-cut-pro") {
        Some("final-cut-pro")
    } else {
        None
    };
    let keymap = keymap_preset.and_then(|p| keymap::apply_preset(p).ok().map(|k| keymap::to_value(&k)));

    let workspace_preset = if has("davinci-resolve") {
        "davinci-resolve"
    } else if has("after-effects") {
        "after-effects"
    } else if has("premiere-pro") {
        "premiere-pro"
    } else if has("final-cut-pro") {
        "final-cut-pro"
    } else {
        "default"
    };

    let bundle = PersistedInterfaceMod {
        version: INTERFACE_MOD_VERSION,
        theme: (theme != ThemeOverride::default()).then_some(theme),
        chrome,
        controls,
        keymap,
        suspended_mods: BTreeMap::new(),
        studio_name: Some(studio_name),
        baseline: None,
    };
    (bundle, workspace_preset.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_plane::{FloatingPanelRect, PanelHeaderOverride, StatusBarOverride, ToolbarOverride};
    use pm_design::{ControlMaterial, ControlShape, ControlStyle, UiComponentSpec, UiMountMode};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn unique_temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pm-interface-mod-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_save_and_load_round_trip_full_interface_mod() {
        let dir = unique_temp_dir("roundtrip");
        let session_path = dir.join("session.json");
        let mod_path = PersistedInterfaceMod::path_for_session(&session_path);
        assert_eq!(mod_path, dir.join("interface-mod.json"));

        let mut theme = ThemeOverride::default();
        theme.set_mode(Some("dark")).unwrap();
        theme
            .patch_tokens(Some(Scheme::Dark), [("colors.window", "#141418"), ("colors.accent", "#E05252")])
            .unwrap();
        theme.set_custom_css(Some("/* persisted */".into()));

        let mut panel_headers = BTreeMap::new();
        panel_headers.insert(
            "inspector".into(),
            PanelHeaderOverride {
                title: Some("Resolve Inspector".into()),
                icon: None,
                badge: Some("PRO".into()),
                hidden: None,
            },
        );
        let mut floating_panels = BTreeMap::new();
        floating_panels.insert(
            "scopes".into(),
            FloatingPanelRect {
                x: 40.,
                y: 80.,
                width: 320.,
                height: 240.,
                visible: true,
            },
        );
        let chrome = ChromeOverrides {
            panel_headers,
            toolbar: ToolbarOverride {
                order: Some(vec!["tools".into(), "title".into(), "settings".into()]),
                style: Some("unifiedCompact".into()),
                display_mode: Some("iconOnly".into()),
                visible: Some(false),
                ..ToolbarOverride::default()
            },
            status_bar: StatusBarOverride {
                visible: Some(true),
                hide_defaults: Some(true),
                items: Some(vec![json!({ "id": "custom.status", "text": "READY" })]),
                ..StatusBarOverride::default()
            },
            timeline: Default::default(),
            floating_panels,
        };

        let mut controls = ControlStyleRegistry::default();
        controls
            .set(
                "toolbar.tools",
                ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Square),
                    radius: Some(2.0),
                    fill: Some(0x1F1F23),
                    ..Default::default()
                },
            )
            .unwrap();
        controls
            .set(
                "timeline:mode",
                ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    variant: Some("underline".into()),
                    accent: Some(0xE05252),
                    ..Default::default()
                },
            )
            .unwrap();
        let top_bar_spec: UiComponentSpec = serde_json::from_value(json!({
            "id": "resolve.top",
            "kind": "row",
            "label": "Resolve Top"
        }))
        .unwrap();
        controls
            .mount("chrome.topBar", UiMountMode::Replace, top_bar_spec)
            .unwrap();

        let km = Keymap {
            preset: "davinci-resolve".into(),
            bindings: vec![],
        };

        let bundle = PersistedInterfaceMod {
            version: INTERFACE_MOD_VERSION,
            theme: Some(theme),
            chrome,
            controls,
            keymap: Some(keymap::to_value(&km)),
            ..PersistedInterfaceMod::default()
        };

        bundle.save_atomic(&mod_path).unwrap();
        let loaded = PersistedInterfaceMod::load(&mod_path).expect("should load persisted mod");
        assert_eq!(loaded, bundle);

        // No leftover temp files in directory.
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["interface-mod.json"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_corrupt_or_forbidden_interface_mod_degrades_cleanly() {
        let dir = unique_temp_dir("degrade");
        let missing = dir.join("missing.json");
        assert!(PersistedInterfaceMod::load(&missing).is_none());

        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, "{ not valid json !!!").unwrap();
        assert!(PersistedInterfaceMod::load(&corrupt).is_none());

        let wrong_version = dir.join("wrong_version.json");
        std::fs::write(&wrong_version, r#"{"version":999}"#).unwrap();
        assert!(PersistedInterfaceMod::load(&wrong_version).is_none());

        let forbidden = dir.join("forbidden.json");
        std::fs::write(
            &forbidden,
            serde_json::to_string(&json!({
                "version": 1,
                "controls": {
                    "controls": {
                        "settings.general": { "hidden": true }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(PersistedInterfaceMod::load(&forbidden).is_none());

        let forbidden_system = dir.join("forbidden_system.json");
        std::fs::write(
            &forbidden_system,
            serde_json::to_string(&json!({
                "version": 1,
                "controls": {
                    "controls": {
                        "system.trafficLights": { "hidden": true }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(PersistedInterfaceMod::load(&forbidden_system).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interface_baseline_layout_and_fork_only_cards_and_round_trip() {
        let stock = EditorControlPlane::default();
        let before = InterfaceBaseline::new(stock.clone(), json!({"enabled_extensions":["effect"]}), None);
        let tokens = pm_design::Tokens::new(Scheme::Dark, pm_design::Accessibility::default());
        let suspended = BTreeMap::new();
        let fact = |plane: &EditorControlPlane, changes: &[String]| build_interface_mods_fact_with_baseline(
            plane, &tokens, "Design", None, &suspended, 1, Some(&before), changes,
        );
        assert_eq!(fact(&stock, &[])["hasMods"], false);
        let mut edited = stock.clone();
        edited.layout.full_width_bottom = !stock.layout.full_width_bottom;
        assert_eq!(fact(&edited, &[])["mods"][0]["id"], "mod.studio");
        assert_eq!(fact(&edited, &[])["activeSubtitle"], "Layout");
        let forks = vec!["extensions / forks".into()];
        assert_eq!(fact(&stock, &forks)["mods"][0]["enabled"], true);
        let old_suspended = BTreeMap::from([("mod.studio".into(), json!({"bundle": {}}))]);
        let leftovers = vec!["layout".into(), "timeline".into(), "shortcuts".into(), "extensions / forks".into()];
        let legacy_fact = build_interface_mods_fact_with_baseline(
            &stock, &tokens, "Design", None, &old_suspended, 1, None, &leftovers);
        assert_eq!(legacy_fact["mods"][0]["id"], "mod.studio");
        assert_eq!(legacy_fact["mods"][0]["enabled"], true);
        assert_eq!(legacy_fact["activeSubtitle"], "Layout, timeline, shortcuts, extensions / forks");
        let clean_fact = build_interface_mods_fact_with_baseline(
            &stock, &tokens, "Design", None, &old_suspended, 1, None, &[]);
        assert_eq!(clean_fact["mods"][0]["enabled"], false);
        edited = stock.clone();
        edited.active_tool = "toolPen".into();
        edited.active_shape_variant = "ellipse".into();
        assert_eq!(fact(&edited, &[])["hasMods"], false, "editing state is not a mod");

        let bundle = PersistedInterfaceMod { baseline: Some(before), ..Default::default() };
        let serialized = serde_json::to_value(&bundle).unwrap();
        assert_eq!(serde_json::from_value::<PersistedInterfaceMod>(serialized).unwrap(), bundle);
        assert!(serde_json::from_value::<PersistedInterfaceMod>(json!({})).unwrap().baseline.is_none());
    }

    #[test]
    fn interface_baseline_summary_tracks_every_shell_surface() {
        let stock = EditorControlPlane::default();
        let before = InterfaceBaseline::new(stock.clone(), Value::Null, None);
        let mut modified = stock.clone();
        modified.apply_named_preset("after-effects").unwrap();
        modified.apply_keymap_preset("premiere-pro").unwrap();
        modified.chrome.status_bar.visible = Some(false);
        modified.chrome.panel_headers.insert("timeline".into(), crate::control_plane::PanelHeaderOverride {
            title: Some("Custom Timeline".into()), ..Default::default()
        });
        modified.chrome.timeline.row_height = Some(42.0);
        assert!(before.shell_changes(&modified).contains(&"layout"));
        assert!(before.shell_changes(&modified).contains(&"shortcuts"));
        assert!(before.shell_changes(&modified).contains(&"theme"));
        assert!(before.shell_changes(&modified).contains(&"toolbar"));
        assert!(before.shell_changes(&modified).contains(&"status bar"));
        assert!(before.shell_changes(&modified).contains(&"panel headers"));
        assert!(before.shell_changes(&modified).contains(&"timeline"));
        assert!(before.shell_changes(&stock).is_empty());
    }

    #[test]
    fn interface_baseline_tracks_new_title_chrome_without_other_changes() {
        let stock = EditorControlPlane::default();
        let before = InterfaceBaseline::new(stock.clone(), Value::Null, None);
        let mut edited = stock.clone();
        edited.chrome.toolbar.apply_patch(&json!({
            "home":{"visible":false,"icon":"star"},
            "projectTitle":{"visible":false},
            "projectMenu":{"recentCount":2},
            "settings":{"glass":false}
        })).unwrap();
        assert_eq!(before.shell_changes(&edited), vec!["toolbar"]);
        let saved = InterfaceBaseline::new(edited, Value::Null, None);
        let roundtrip: InterfaceBaseline = serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
        assert_eq!(roundtrip, saved);
        assert_eq!(roundtrip.plane.chrome.toolbar.to_camel_json()["settings"]["glass"], false);
        assert!(before.plane.chrome.toolbar.is_empty());
    }

    #[test]
    fn default_powermove_hiding_extension_items_reports_clean_default_preset() {
        let mut plane = EditorControlPlane::default();
        plane.active_workspace_id = "design".into();
        plane.chrome.toolbar.hide_extension_items = Some(true);
        let tokens = pm_design::Tokens::new(Scheme::Dark, pm_design::Accessibility::default());
        let fact = build_interface_mods_fact(&plane, &tokens, "Design", None, &BTreeMap::new(), 1);
        assert_eq!(fact["hasMods"], json!(false));
        assert_eq!(fact["activeName"], json!("Default Powermove"));

        let mut ae_plane = EditorControlPlane::default();
        ae_plane.apply_named_preset("after-effects").unwrap();
        let ae_fact = build_interface_mods_fact(
            &ae_plane,
            &tokens,
            "After Effects",
            Some("After Effects Studio"),
            &BTreeMap::new(),
            2,
        );
        assert_eq!(ae_fact["hasMods"], json!(true));
        assert_eq!(ae_fact["activeName"], json!("After Effects Studio"));
    }
}
