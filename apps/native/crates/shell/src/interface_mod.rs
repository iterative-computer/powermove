//! Durable persistence for Powermove's live UI modifications (theme,
//! chrome overrides, control styles / component mounts, and keymap).
//! Persisted beside `session.json` as `interface-mod.json` when a window
//! session path exists, and embedded inside portable workspace bundles.
use crate::{
    control_plane::{EditorChromeState, EditorControlPlane},
    keymap::{self, Keymap},
};
use pm_design::{Accessibility, ControlStyleRegistry, Scheme, ThemeOverride, presets};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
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
    /// The project this interface belongs to; `None` for one used in every
    /// project (`InterfaceShelf`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// What it is called in Settings, when it was given a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The interface this one is a copy of (its place on the shelf where it
    /// was made); `None` for one made where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Its picture in Settings (`InterfaceShelf::picture`), once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// The page it was last on (`Editor::interface_page`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<Value>,
    /// Set once this interface has been through [`Self::retire_editor_preset`].
    /// A file from before Powermove dropped its editor presets has none.
    #[serde(default)]
    pub presets_retired: bool,
}

/// Interfaces not on screen now: each project's own, the one used in every
/// project while a project with its own is open, and the spares a project
/// put away for another. One file each, in `interface-mods` beside
/// `session.json`.
#[derive(Clone, Debug)]
pub struct InterfaceShelf(PathBuf);

/// Where an interface stands on the shelf: its file's name.
pub mod place {
    pub const EVERYWHERE: &str = "all-projects";
    const PROJECT: &str = "project-";
    const SPARE: &str = "spare-";
    /// `None` is the one used in every project. An id is written out in hex:
    /// it names a file, whatever is in it.
    pub fn of(project: Option<&str>) -> String {
        match project {
            None => EVERYWHERE.into(),
            Some(id) => PROJECT.to_owned() + &id.bytes().map(|byte| format!("{byte:02x}")).collect::<String>(),
        }
    }
    /// The project whose place this is.
    pub fn project(place: &str) -> Option<String> {
        let hex = place.strip_prefix(PROJECT)?;
        let bytes: Option<Vec<u8>> = (0..hex.len()).step_by(2)
            .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok()).collect();
        String::from_utf8(bytes?).ok()
    }
    pub fn is(place: &str) -> bool {
        place == EVERYWHERE || project(place).is_some()
            || place.strip_prefix(SPARE).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }
    pub(super) fn spare(n: u128) -> String {
        format!("{SPARE}{n}")
    }
}
const STANDARD_PICTURE: &str = "standard-";
/// Counts the shelf's changes, so a list of what stands on it is read again
/// only after one.
static SHELF_CHANGES: AtomicU64 = AtomicU64::new(1);

/// A complete interface as the Settings switch saves it (`saved`), and
/// whether it was `on`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShelvedInterface {
    pub on: bool,
    pub saved: Value,
}

impl InterfaceShelf {
    pub fn beside(session_path: &Path) -> Self {
        Self(session_path.with_file_name("interface-mods"))
    }
    pub fn changes() -> u64 {
        SHELF_CHANGES.load(Ordering::Relaxed)
    }
    fn file(&self, place: &str) -> PathBuf {
        self.0.join(format!("{place}.json"))
    }
    pub fn read(&self, project: Option<&str>) -> Option<ShelvedInterface> {
        self.at(&place::of(project))
    }
    /// The one that stands at `place`.
    pub fn at(&self, place: &str) -> Option<ShelvedInterface> {
        if !place::is(place) {
            return None;
        }
        let bytes = std::fs::read(self.file(place)).ok()?;
        serde_json::from_slice(&bytes)
            .inspect_err(|err| eprintln!("Warning: ignoring a malformed saved interface: {err}"))
            .ok()
    }
    /// Every interface on the shelf with its place, the latest first.
    pub fn all(&self) -> Vec<(String, ShelvedInterface)> {
        let mut places: Vec<_> = std::fs::read_dir(&self.0).into_iter().flatten().flatten()
            .filter_map(|entry| {
                let place = entry.file_name().to_str()?.strip_suffix(".json")?.to_owned();
                let at = entry.metadata().and_then(|m| m.modified()).ok()?;
                place::is(&place).then_some((std::cmp::Reverse(at), place))
            })
            .collect();
        places.sort();
        places.into_iter().filter_map(|(_, place)| Some((place.clone(), self.at(&place)?))).collect()
    }
    /// When the one at `place` was last put there.
    pub fn since(&self, place: &str) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.file(place)).and_then(|m| m.modified()).ok()
    }
    /// Names the one at `place`. It is no later a version for that.
    pub fn name(&self, place: &str, title: &str) -> std::io::Result<()> {
        let Some(mut interface) = self.at(place) else { return Ok(()) };
        let since = self.since(place);
        interface.saved["title"] = title.into();
        self.put(place, Some(&interface))?;
        match since {
            Some(since) => std::fs::File::options().write(true).open(self.file(place))?.set_modified(since),
            None => Ok(()),
        }
    }
    /// Where an interface's picture is: a file named by what it shows.
    pub fn picture(&self, name: &str) -> Option<PathBuf> {
        (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .then(|| self.0.join("pictures").join(format!("{name}.jpg")))
    }
    /// Keeps a picture and returns its name.
    pub fn keep_picture(&self, jpeg: &[u8], standard: bool) -> std::io::Result<String> {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        jpeg.hash(&mut hash);
        let name = format!("{}{:016x}", if standard { STANDARD_PICTURE } else { "" }, hash.finish());
        write_atomic(&self.0.join("pictures").join(format!("{name}.jpg")), jpeg)?;
        Ok(name)
    }
    /// The name of the last picture of Powermove's own interface.
    pub fn standard_picture(&self) -> Option<String> {
        std::fs::read_dir(self.0.join("pictures")).ok()?.flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_str()?.strip_suffix(".jpg")?.to_owned();
                name.starts_with(STANDARD_PICTURE).then_some((entry.metadata().and_then(|m| m.modified()).ok()?, name))
            })
            .max().map(|(_, name)| name)
    }
    /// Deletes the pictures `used` doesn't name.
    pub fn drop_pictures_but(&self, used: &std::collections::BTreeSet<String>) {
        for entry in std::fs::read_dir(self.0.join("pictures")).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "jpg")
                && path.file_stem().and_then(|s| s.to_str()).is_some_and(|name| !used.contains(name))
            {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    /// Keeps an interface no project has now, at a place of its own.
    pub fn spare(&self, interface: &ShelvedInterface) -> std::io::Result<String> {
        let mut n = std::time::UNIX_EPOCH.elapsed().map(|t| t.as_millis()).unwrap_or_default();
        while self.file(&place::spare(n)).exists() {
            n += 1;
        }
        let place = place::spare(n);
        self.put(&place, Some(interface))?;
        Ok(place)
    }
    /// `None` takes it off the shelf.
    pub fn write(&self, project: Option<&str>, interface: Option<&ShelvedInterface>) -> std::io::Result<()> {
        self.put(&place::of(project), interface)
    }
    pub fn put(&self, place: &str, interface: Option<&ShelvedInterface>) -> std::io::Result<()> {
        SHELF_CHANGES.fetch_add(1, Ordering::Relaxed);
        let path = self.file(place);
        let Some(interface) = interface else {
            return match std::fs::remove_file(path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            };
        };
        let bytes = serde_json::to_vec_pretty(interface)?;
        write_atomic(&path, &bytes)
    }
}

/// The Settings › Mods card that brings back the look an update took off.
pub const PREVIOUS_LOOK: &str = "mod.previous";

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
        if before.chrome.window != plane.chrome.window { parts.push("whole window"); }
        if toolbar_looks(&before.chrome.toolbar) != toolbar_looks(&plane.chrome.toolbar) { parts.push("toolbar"); }
        if before.chrome.status_bar != plane.chrome.status_bar { parts.push("status bar"); }
        if before.chrome.panel_headers != plane.chrome.panel_headers { parts.push("panel headers"); }
        if before.chrome.timeline != plane.chrome.timeline { parts.push("timeline"); }
        if before.controls != plane.controls { parts.push("controls"); }
        if before.keymap != plane.keymap { parts.push("shortcuts"); }
        if before.layout != plane.layout || before.maximized_panel != plane.maximized_panel
            || before.chrome.floating_panels != plane.chrome.floating_panels
            || before.active_workspace_id != plane.active_workspace_id
            || !same_pages(&before.workspaces, &plane.workspaces) || before.workspace_trash != plane.workspace_trash
            || before.default_workspace_id != plane.default_workspace_id
        {
            parts.push("layout");
        }
        parts
    }
}

/// The toolbar as it shows: that extensions' items stay out of it is how
/// Powermove's own is kept, never a change to it.
fn toolbar_looks(toolbar: &crate::control_plane::ToolbarOverride) -> crate::control_plane::ToolbarOverride {
    crate::control_plane::ToolbarOverride { hide_extension_items: None, ..toolbar.clone() }
}

/// A workspace record as it shows, however it was written: which panels are
/// where, and the look that travels with it.
pub fn page_looks(record: &Value) -> Value {
    json!({
        "id": record["id"], "name": record["name"], "density": record["density"],
        "layout": crate::workspace::layout(record), "interfaceMod": page_interface(record),
    })
}
/// The look a workspace record carries; one that says nothing is none.
fn page_interface(record: &Value) -> Value {
    let carried = &record["interfaceMod"];
    let plain = serde_json::from_value::<PersistedInterfaceMod>(carried.clone()).is_ok_and(|bundle| {
        bundle.theme.as_ref().is_none_or(|theme| *theme == ThemeOverride::default())
            && ChromeOverrides { toolbar: toolbar_looks(&bundle.chrome.toolbar), ..bundle.chrome.clone() } == ChromeOverrides::default()
            && bundle.controls == ControlStyleRegistry::default()
            && bundle.keymap.as_ref().is_none_or(|map| keymap::parse(map).is_ok_and(|map| map == Keymap::default()))
    });
    if plain { Value::Null } else { carried.clone() }
}
fn same_pages(a: &[Value], b: &[Value]) -> bool {
    a == b || a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a == b || page_looks(a) == page_looks(b))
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
            project: None,
            title: None,
            origin: None,
            picture: None,
            page: None,
            presets_retired: true,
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
            project: None,
            title: None,
            origin: None,
            picture: None,
            page: None,
            presets_retired: true,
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
            project: None,
            title: None,
            origin: None,
            picture: None,
            page: None,
            presets_retired: true,
        }
    }

    /// Takes off, once, the editor preset an interface from an earlier version
    /// wears, for Powermove's own look with what the person changed themselves
    /// left on it. The look as it was stays in Settings › Mods, turned off.
    /// Shortcuts are untouched ([`Keymap`] reads a preset's keys as the
    /// person's own). True when something changed.
    pub fn retire_editor_preset(&mut self) -> bool {
        if std::mem::replace(&mut self.presets_retired, true) {
            return false;
        }
        if let Some(plane) = self.baseline.as_mut().map(|b| &mut b.plane) {
            take_off_preset(&mut plane.theme, &mut plane.chrome, &mut plane.controls);
        }
        let before = Self { baseline: None, suspended_mods: BTreeMap::new(), ..self.clone() };
        let mut theme = self.theme.take().unwrap_or_default();
        let worn = take_off_preset(&mut theme, &mut self.chrome, &mut self.controls);
        self.theme = (theme != ThemeOverride::default()).then_some(theme);
        if worn {
            self.suspended_mods.insert(PREVIOUS_LOOK.into(), json!({ "bundle": before }));
        }
        worn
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
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(path, &bytes)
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

/// Writes `path` through a sibling file, so a reader never sees half of it.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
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
    let write_result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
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

/// The interface's name in Settings › Mods & Extensions before the app says
/// what it is called (`Controller::listed_interfaces`).
/// Removes the editor preset a look wears (most of its colours), leaving
/// every value the person set differently or added.
fn take_off_preset(
    theme: &mut ThemeOverride,
    chrome: &mut ChromeOverrides,
    controls: &mut ControlStyleRegistry,
) -> bool {
    let worn = presets::EDITORS.into_iter().find_map(|id| {
        let preset = ThemeOverride::preset(id)?;
        let same = preset.dark_tokens.iter().filter(|(k, v)| theme.dark_tokens.get(*k) == Some(v));
        (same.count() * 2 > preset.dark_tokens.len()).then_some((id, preset))
    });
    let Some((id, preset)) = worn else { return false };
    let mut styles = ControlStyleRegistry::default();
    let _ = styles.apply_preset(id);
    subtract(theme, &preset);
    subtract(controls, &styles);
    subtract(&mut chrome.panel_headers, &presets::section(id, "headers").unwrap_or_default());
    subtract(&mut chrome.toolbar, &presets::section(id, "toolbar").unwrap_or_default());
    subtract(&mut chrome.timeline, &presets::section(id, "timeline").unwrap_or_default());
    true
}
/// `value` without what it has exactly as `base` has it.
pub(crate) fn subtract<T: Serialize + DeserializeOwned>(value: &mut T, base: &T) {
    fn without(value: Value, base: &Value) -> Option<Value> {
        match (value, base) {
            (value, base) if value == *base => None,
            (Value::Object(fields), Value::Object(base)) => {
                let left: serde_json::Map<_, _> = fields
                    .into_iter()
                    .filter_map(|(k, v)| {
                        let left = match base.get(&k) {
                            Some(base) => without(v, base)?,
                            None => v,
                        };
                        Some((k, left))
                    })
                    .collect();
                (!left.is_empty()).then_some(Value::Object(left))
            }
            (value, _) => Some(value),
        }
    }
    let (Ok(own), Ok(base)) = (serde_json::to_value(&*value), serde_json::to_value(base)) else {
        return;
    };
    if let Ok(left) = serde_json::from_value(without(own, &base).unwrap_or_else(|| json!({}))) {
        *value = left;
    }
}

/// The window's own interface in the Settings snapshot (`mod.studio`), on or
/// off. "Previous look" can stand there alone.
pub fn own_card(fact: &mut Value) -> Option<&mut Value> {
    fact["mods"].as_array_mut()?.iter_mut().find(|card| card["id"] == "mod.studio")
}

/// The interface's name in Settings › Mods & Extensions: what the person
/// was given ("Your interface") while one is on, Powermove's own otherwise.
pub fn interface_name(active: bool) -> String {
    if active { "Interface changes" } else { "Default Powermove" }.into()
}

/// Builds the live Settings › Mods & Extensions snapshot from editor state.
/// A layout-only or extension-only mod (`app_changes`) is also switchable.
pub fn build_interface_mods_fact(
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
    let has_window = plane.chrome.window.is_some();
    let flat_chrome_active = has_theme || has_toolbar || has_controls;
    let has_shortcuts = plane.keymap != Keymap::default();
    let studio_active = if let Some(baseline) = baseline {
        !baseline.shell_changes(plane).is_empty() || !app_changes.is_empty()
    } else if let Some(saved) = suspended.get("mod.studio") {
        // A full snapshot means the user switched this interface off. Late
        // extension and workspace updates can still describe the old layout.
        // Only legacy shell-only bundles need those signals to detect a mod.
        saved.get("state").is_none() && !app_changes.is_empty()
    } else {
        !app_changes.is_empty() || flat_chrome_active || has_timeline || has_status_bar
            || has_headers || has_window || has_shortcuts
    };

    let _ = (studio_name, workspace_name);
    let active_name = interface_name(studio_active);

    let mut parts: Vec<&str> = Vec::new();
    if has_window {
        parts.push("whole window");
    }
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
            .unwrap_or("Interface changes");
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

    if suspended.contains_key(PREVIOUS_LOOK) {
        mods.push(json!({
            "id": PREVIOUS_LOOK,
            "name": "Previous look",
            "subtitle": "The editor look you had before Powermove went back to its own",
            "kind": "chrome",
            "enabled": false,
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

    /// An interface from before the editor presets went, as its file reads.
    fn from_before(plane: &EditorControlPlane) -> PersistedInterfaceMod {
        let mut old = json!(PersistedInterfaceMod::from_control_plane(plane));
        old.as_object_mut().unwrap().remove("presetsRetired");
        serde_json::from_value(old).unwrap()
    }

    #[test]
    fn a_worn_editor_preset_comes_off_once_and_leaves_the_persons_changes() {
        for id in presets::EDITORS {
            let mut plane = EditorControlPlane::default();
            plane.apply_named_preset(id).unwrap();
            plane.chrome.floating_panels.clear();
            let mut plain = from_before(&plane);
            let was = plain.clone();
            assert!(plain.retire_editor_preset(), "{id}");
            assert_eq!(plain.theme, None, "{id}");
            assert_eq!(plain.chrome, ChromeOverrides::default(), "{id}");
            assert!(plain.controls.is_empty(), "{id}");
            assert_eq!(plain.keymap, was.keymap, "{id} keeps its keys");
            assert!(!plain.clone().retire_editor_preset(), "{id}: once");
            let kept: PersistedInterfaceMod =
                serde_json::from_value(plain.suspended_mods[PREVIOUS_LOOK]["bundle"].clone()).unwrap();
            assert_eq!((kept.theme, kept.chrome, kept.controls), (was.theme, was.chrome, was.controls));

            // Their own accent, renamed panel, row height and button stay.
            plane.theme.dark_tokens.insert("colors.accent".into(), "#12AB34".into());
            plane.chrome.panel_headers.insert(
                "inspector".into(),
                PanelHeaderOverride { title: Some("Knobs".into()), ..Default::default() },
            );
            plane.chrome.timeline.row_height = Some(41.);
            let mine = ControlStyle { radius: Some(11.), ..Default::default() };
            plane.controls.controls.insert("toolbar:export".into(), mine.clone());
            let mut changed = from_before(&plane);
            assert!(changed.retire_editor_preset(), "{id}");
            let theme = changed.theme.as_ref().unwrap();
            assert_eq!(json!(theme), json!({"dark_tokens": {"colors.accent": "#12AB34"}}), "{id}");
            assert_eq!(changed.chrome.panel_headers.len(), 1, "{id}");
            assert_eq!(changed.chrome.panel_headers["inspector"].title.as_deref(), Some("Knobs"));
            assert_eq!(changed.chrome.timeline.row_height, Some(41.));
            assert_eq!(changed.controls.controls["toolbar:export"], mine);
            assert_eq!(changed.controls.controls.len(), 1, "{id}");
            changed.validate().unwrap();
        }
        // A look of their own is not a preset, and one put on since stays.
        let mut own = EditorControlPlane::default();
        own.theme.dark_tokens.insert("colors.panel".into(), "#101418".into());
        let mut own = from_before(&own);
        let was = own.clone();
        assert!(!own.retire_editor_preset());
        assert_eq!((own.theme, own.suspended_mods.len()), (was.theme, 0));
        let mut since = EditorControlPlane::default();
        since.apply_named_preset("premiere-pro").unwrap();
        assert!(!PersistedInterfaceMod::from_control_plane(&since).retire_editor_preset());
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
            strings: [("Composition".to_owned(), "Project".to_owned())].into_iter().collect(),
            panel_replacements: [("timeline".to_owned(), "my-timeline".to_owned())].into_iter().collect(),
            extensions: ["my-timeline".to_owned()].into_iter().collect(),
            window: Some(crate::control_plane::WindowInterface { panel: "my-window".into(), navigation: true }),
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
    fn each_project_keeps_its_own_interface_on_the_shelf() {
        let dir = unique_temp_dir("shelf");
        let shelf = InterfaceShelf::beside(&dir.join("session.json"));
        let one = |name: &str| ShelvedInterface { on: true, saved: json!({ "name": name }) };
        assert_eq!(shelf.read(Some("a")), None);
        shelf.write(Some("a"), Some(&one("a"))).unwrap();
        // An id is a name, never a path.
        shelf.write(Some("../a"), Some(&one("dots"))).unwrap();
        shelf.write(None, Some(&one("all"))).unwrap();
        assert_eq!(shelf.read(Some("a")), Some(one("a")));
        assert_eq!(shelf.read(Some("../a")), Some(one("dots")));
        assert_eq!(shelf.read(None), Some(one("all")));
        assert_eq!(shelf.read(Some("b")), None);
        assert_eq!(std::fs::read_dir(dir.join("interface-mods")).unwrap().count(), 3);
        shelf.write(Some("a"), None).unwrap();
        shelf.write(Some("a"), None).unwrap();
        assert_eq!(shelf.read(Some("a")), None);
        std::fs::write(dir.join("interface-mods/all-projects.json"), "{").unwrap();
        assert_eq!(shelf.read(None), None);
        // One no project has any more keeps a place of its own.
        let changes = InterfaceShelf::changes();
        let (first, second) = (shelf.spare(&one("x")).unwrap(), shelf.spare(&one("y")).unwrap());
        assert_ne!(first, second);
        assert!(InterfaceShelf::changes() > changes);
        std::fs::write(dir.join("interface-mods/notes.json"), "{}").unwrap();
        let mut places: Vec<_> = shelf.all().into_iter().map(|(place, _)| place).collect();
        places.sort();
        assert_eq!(places, [place::of(Some("../a")), first.clone(), second]);
        assert_eq!(place::project(&place::of(Some("../a"))).as_deref(), Some("../a"));
        assert_eq!(shelf.at(&first), Some(one("x")));
        assert_eq!(shelf.at("../session"), None);
        // A name is not a later version: the date stays, and so do pictures
        // something still uses.
        let since = shelf.since(&first);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let picture = shelf.keep_picture(b"one", false).unwrap();
        let standard = shelf.keep_picture(b"one", true).unwrap();
        shelf.name(&first, "Edit Desk").unwrap();
        assert_eq!(shelf.at(&first).unwrap().saved["title"], "Edit Desk");
        assert_eq!(shelf.since(&first), since);
        assert_eq!(shelf.standard_picture().as_deref(), Some(standard.as_str()));
        shelf.drop_pictures_but(&[standard.clone()].into());
        assert!(!shelf.picture(&picture).unwrap().exists() && shelf.picture(&standard).unwrap().exists());
        assert!(shelf.picture("../session").is_none());
        let _ = std::fs::remove_dir_all(dir);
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
    fn switching_to_powermove_stays_selected_as_extensions_settle() {
        let stock = EditorControlPlane::default();
        let tokens = pm_design::Tokens::new(Scheme::Dark, Default::default());
        let mut custom = stock.clone();
        custom.chrome.window = Some(crate::control_plane::WindowInterface {
            panel: "studio-desk".into(),
            navigation: false,
        });
        let saved = InterfaceBaseline::new(custom.clone(), json!({}), None);
        let suspended = BTreeMap::from([(
            "mod.studio".into(),
            json!({"name": "Studio", "state": saved, "extensions": ["studio-desk"]}),
        )]);
        let facts = |changes: &[String]| {
            build_interface_mods_fact(&stock, &tokens, "Design", None, &suspended, 1, None, changes)
        };
        assert_eq!(facts(&[])["hasMods"], false);
        let late = facts(&["extensions / forks".into(), "layout".into()]);
        assert_eq!(late["hasMods"], false);
        assert_eq!(late["mods"][0]["enabled"], false);
        assert_eq!(late["mods"][0]["name"], "Studio");

        // Choosing the saved interface again starts a new baseline.
        let before = InterfaceBaseline::new(stock, json!({}), None);
        let restored = build_interface_mods_fact(
            &custom, &tokens, "Design", None, &BTreeMap::new(), 2, Some(&before), &[],
        );
        assert_eq!(restored["mods"][0]["enabled"], true);
    }

    #[test]
    fn interface_baseline_layout_and_fork_only_cards_and_round_trip() {
        let stock = EditorControlPlane::default();
        let before = InterfaceBaseline::new(stock.clone(), json!({"enabled_extensions":["effect"]}), None);
        let tokens = pm_design::Tokens::new(Scheme::Dark, pm_design::Accessibility::default());
        let suspended = BTreeMap::new();
        let fact = |plane: &EditorControlPlane, changes: &[String]| build_interface_mods_fact(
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
        let legacy_fact = build_interface_mods_fact(
            &stock, &tokens, "Design", None, &old_suspended, 1, None, &leftovers);
        assert_eq!(legacy_fact["mods"][0]["id"], "mod.studio");
        assert_eq!(legacy_fact["mods"][0]["enabled"], true);
        assert_eq!(legacy_fact["activeSubtitle"], "Layout, timeline, shortcuts, extensions / forks");
        let clean_fact = build_interface_mods_fact(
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
    fn powermoves_own_interface_written_another_way_is_no_interface() {
        let mut stock = EditorControlPlane::default();
        stock.chrome.toolbar.hide_extension_items = Some(true);
        stock.workspaces = vec![crate::workspace::preset("design").unwrap()];
        let before = InterfaceBaseline::new(stock.clone(), Value::Null, None);
        let mut now = stock.clone();
        now.chrome.toolbar.hide_extension_items = None;
        now.workspaces[0]["dismissedPanels"] = json!(["voiceover"]);
        now.workspaces[0]["chrome"] = json!({});
        now.workspaces[0]["interfaceMod"] = json!({
            "version": 1, "theme": {}, "chrome": {"toolbar": {}, "status_bar": {}}, "controls": {},
            "keymap": Keymap::default(),
        });
        assert!(before.shell_changes(&now).is_empty());
        now.workspaces[0]["interfaceMod"]["chrome"]["toolbar"]["style"] = json!("expanded");
        assert_eq!(before.shell_changes(&now), vec!["layout"]);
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
        let fact = build_interface_mods_fact(&plane, &tokens, "Design", None, &BTreeMap::new(), 1, None, &[]);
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
            None,
            &[],
        );
        assert_eq!(ae_fact["hasMods"], json!(true));
        // A stored studio name from the old editor mash never shows: the
        // app names the interface.
        assert_eq!(ae_fact["activeName"], json!("Interface changes"));
    }
}
