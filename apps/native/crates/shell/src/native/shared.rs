//! What the window's chrome is told and what it says, without a word of how it
//! is drawn: commands, menu rows, toolbar items and their order, and the state
//! the app gives a window.
use super::{set_viewer_preference, settings, viewer_preference};
use crate::{
    menu::{self, TOOLS},
    transient::Choice,
};
use pm_design::is_protected_command;
use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap},
    path::Path,
    rc::Rc,
};
#[derive(Clone, Debug)]
pub struct Command {
    pub name: String,
    pub args: Vec<serde_json::Value>,
    pub token: Option<u64>,
}
/// A context-menu row. An empty label is a separator.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuEntry {
    pub label: String,
    pub command: String,
    /// Shows a checkmark (current state, e.g. the panel's dock).
    pub checked: bool,
    pub enabled: bool,
    pub children: Vec<MenuEntry>,
    /// A section's title (the keyframe menu's "Keyframe"): no action.
    pub header: bool,
    /// The key the menu bar shows for the row's command (`menu::chord_for`).
    pub shortcut: Option<String>,
}
impl MenuEntry {
    pub fn item(label: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            command: command.into(),
            checked: false,
            enabled: true,
            children: vec![],
            header: false,
            shortcut: None,
        }
    }
    /// A section's title row.
    pub fn header(label: impl Into<String>) -> Self {
        Self {
            header: true,
            enabled: false,
            ..Self::item(label, "")
        }
    }
    pub fn submenu(label: impl Into<String>, children: Vec<MenuEntry>) -> Self {
        Self {
            enabled: !children.is_empty(),
            children,
            ..Self::item(label, "")
        }
    }
    pub fn separator() -> Self {
        Self::default()
    }
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }
}
/// Snapshot of an editor window's shell state for menus, toolbar and palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuState {
    /// Window ▸ Panels: id and title.
    pub panels: Vec<(String, String)>,
    /// Active composition layers offered by the command palette (shared:
    /// equal lists compare by pointer, every frame).
    pub palette_layers: crate::integration::Names,
    pub palette_effects: crate::integration::Names,
    pub open: Vec<String>,
    /// Window ▸ Layout: id, name, built-in (built-ins first).
    pub workspaces: Vec<(String, String, bool)>,
    pub workspace: String,
    pub sidebar: bool,
    pub inspector: bool,
    pub tool: String,
    /// Commands that cannot run now: menu rows dim, the palette omits them.
    pub disabled: std::collections::BTreeSet<String>,
    /// Local workspace history (undo, redo) while the shell owns focus.
    pub workspace_history: [bool; 2],
    pub interface_history: [bool; 2],
    /// Why Add Default Transition is disabled at the current cut.
    pub transition_refusal: Option<String>,
    /// Toggles that are on: their menu rows carry a checkmark.
    pub checked: std::collections::BTreeSet<String>,
    /// Recent projects (library id, name), newest first: the project
    /// name's menu lists them.
    pub recent: Vec<(String, String)>,
}
/// Menu-bar menus whose rows dim when their command cannot run now
/// (`MenuState::disabled`); every menu dims for a sheet.
pub(super) const STATEFUL_MENUS: [&str; 4] = ["Edit", "Composition", "Playback", "View"];
/// Settings › General › Interface › Reduce Interface Motion: this Mac's
/// choice, off until turned on. Views read it through [`settings`], as they
/// do the system's Reduce Motion.
pub(super) const REDUCE_INTERFACE_MOTION: &str = "PowermoveReduceInterfaceMotion";
pub(super) fn interface_motion_choice() -> &'static std::sync::atomic::AtomicBool {
    static CHOICE: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();
    CHOICE.get_or_init(|| viewer_preference(REDUCE_INTERFACE_MOTION, false).into())
}
pub fn reduce_interface_motion() -> bool {
    interface_motion_choice().load(std::sync::atomic::Ordering::Relaxed)
}
/// Saves the choice. Open windows follow once their tokens are rebuilt.
pub fn set_reduce_interface_motion(on: bool) {
    interface_motion_choice().store(on, std::sync::atomic::Ordering::Relaxed);
    set_viewer_preference(REDUCE_INTERFACE_MOTION, on);
}
/// Settings › General › Interface › Split Side Panels Evenly: this Mac's
/// choice, off until turned on. The layout reads it from its tokens.
pub(super) const EVEN_SIDE_PANELS: &str = "PowermoveEvenSidePanels";
pub(super) fn even_side_panels_choice() -> &'static std::sync::atomic::AtomicBool {
    static CHOICE: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();
    CHOICE.get_or_init(|| viewer_preference(EVEN_SIDE_PANELS, false).into())
}
pub fn even_side_panels() -> bool {
    even_side_panels_choice().load(std::sync::atomic::Ordering::Relaxed)
}
/// Saves the choice. Open windows follow once their tokens are rebuilt.
pub fn set_even_side_panels(on: bool) {
    even_side_panels_choice().store(on, std::sync::atomic::Ordering::Relaxed);
    set_viewer_preference(EVEN_SIDE_PANELS, on);
}
/// Whether the interface holds still: the person's choice or the system's.
pub fn motion_reduced() -> bool {
    settings().reduce_motion
}
/// The highest zoom whose layer stays inside Metal's largest drawable.
pub fn zoom_limit(dimensions: [f64; 2], backing: f64) -> f64 {
    8192. / dimensions[0].max(dimensions[1]) / backing
}
/// How many of [`TOOLS`] the toolbar shows; an extension picks others with
/// `toolbar.modify("tools", …)`.
pub(super) const STOCK_TOOLS: usize = 5;
pub(super) const VECTOR_TOOLS: [(&str, &str, &str); 4] = [
    ("toolEditPoints", "cursorarrow", "Move Points"),
    ("toolPen", "pencil.tip", "Pen (G)"),
    ("toolBend", "vector.bend", "Bend"),
    ("toolCut", "scissors", "Cut"),
];
/// The Shape tool's variants: id, menu label, symbol.
pub const SHAPES: [(&str, &str, &str); 5] = [
    ("rect", "Rectangle", "square"),
    ("rounded", "Rounded Rectangle", "app"),
    ("ellipse", "Ellipse", "circle"),
    ("polygon", "Polygon", "hexagon"),
    ("star", "Star", "star"),
];
/// The toolbar's symbol buttons: name (a `TOOLBAR` slot, whose index is the
/// item's tag), symbol, label.
pub(super) const TOOLBAR_BUTTONS: [(&str, &str, &str); 5] = [
    ("sync", "sync.done", "Shared Project"),
    ("agent", "sparkles", "Agent"),
    ("export", "square.and.arrow.up", "Export"),
    ("panelLibrary", "square.grid.2x2", "Panels"),
    ("settings", "gearshape", "Settings"),
];
pub(super) const TOOLBAR: [&str; 10] = [
    "home",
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
/// The toolbar's Add menu, as v1's "+" beside the tools: media, then the
/// layers that are made by a command, not drawn with a tool. An empty row
/// is a separator.
pub const ADD: [(&str, &str); 6] = [
    ("import", "Import Media…"),
    ("", ""),
    ("newSolid", "New Solid"),
    ("newCamera", "New Camera"),
    ("newAdjustment", "New Adjustment Layer"),
    ("newNull", "New Null Object"),
];
/// Additional rows shown in the toolbar's `+` menu when 3D mode is active
/// (Blender-style lights + the Shift+A 3D Add menu).
pub const ADD_3D: [(&str, &str); 7] = [
    ("", ""),
    ("new3d:point", "Point Light"),
    ("new3d:sun", "Sun Light"),
    ("new3d:spot", "Spot Light"),
    ("new3d:area", "Area Light"),
    ("", ""),
    ("studio.addMenu", "Add 3D Object… (⇧A)"),
];
/// The restored session's front window (its id), while its project has
/// yet to show its first frame: the other restored windows open theirs
/// after it, so the one a person sees opens alone (PM-384). 0: none.
static FRONT_RESTORING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A restored session's windows are still joining their tab groups: a
/// window's visibility says nothing yet about which tab the person sees.
static RESTORE_ARRANGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_restore_arranging(arranging: bool) {
    RESTORE_ARRANGING.store(arranging, std::sync::atomic::Ordering::Release);
}
/// Whether restored windows are still joining their tab groups.
pub fn restore_arranging() -> bool {
    RESTORE_ARRANGING.load(std::sync::atomic::Ordering::Acquire)
}
pub fn set_front_restoring(id: Option<u64>) {
    FRONT_RESTORING.store(id.unwrap_or(0), std::sync::atomic::Ordering::Release);
}
/// The front window still opening its restored project, if one is.
pub fn front_restoring() -> Option<u64> {
    Some(FRONT_RESTORING.load(std::sync::atomic::Ordering::Acquire)).filter(|id| *id != 0)
}
/// The toolbar's items in order. Home and the tabs lead; the tools and Add
/// stand in the middle between two flexible spaces; the task pill (only
/// while a task runs), a shared project's push and pull, Agent, Export, a space, then Panels and Settings
/// trail. Home is the strip's first cell, not an item of its own. A space
/// keeps the pill its own capsule (side by side, the system joins two
/// items' glass into one); while the pill is hidden the flexible space
/// before it takes that room, so nothing else moves. The space after push and
/// pull goes with them ([`sync_gap`]).
pub(super) const TOOLBAR_ORDER: [&str; 14] = [
    "title",
    FLEXIBLE,
    "tools",
    "add",
    FLEXIBLE,
    "tasks",
    SPACE,
    "sync",
    SPACE,
    "agent",
    "export",
    SPACE,
    "panelLibrary",
    "settings",
];
pub(super) const EXT_TOOLBAR_ZONES: [(&str, &str); 4] = [
    ("extToolbarLeading", "leading"),
    ("extToolbarCenter", "center"),
    ("extToolbar", "after-add"),
    ("extToolbarTrailing", "trailing"),
];
pub(super) const FLEXIBLE: &str = "\u{0}flexible";
pub(super) const SPACE: &str = "\u{0}space";
/// Where a shared project is against the cloud, for its toolbar item. The app
/// says it in words; a project that isn't shared has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncStatus {
    pub title: String,
    pub tooltip: String,
    /// A symbol name (`crate::icons`), unless something is moving.
    pub symbol: &'static str,
    /// While pushing or pulling: the share done, once it is known.
    pub moving: Option<Option<u8>>,
}
/// The export activity shown in the toolbar. An absent activity means idle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportActivity {
    pub percent: Option<u8>,
    pub count: usize,
    /// They are made, and on their way to clients.
    pub sends: bool,
}
impl ExportActivity {
    pub(super) fn doing(self) -> &'static str {
        if self.sends { "Sending" } else { "Exporting" }
    }
    pub(super) fn title(self) -> String {
        let doing = self.doing();
        match (self.percent, self.count) {
            (Some(percent), _) => format!("{doing} {percent}%"),
            (None, count) if count > 1 => format!("{doing} ({count})…"),
            (None, _) => format!("{doing}…"),
        }
    }

    pub(super) fn tooltip(self) -> String {
        let progress = match self.percent {
            Some(percent) => format!("{} · {percent}%", self.doing()),
            None => format!("{}…", self.doing()),
        };
        let count = if self.count > 1 {
            format!(" · {} {}", self.count, if self.sends { "videos" } else { "exports" })
        } else {
            String::new()
        };
        format!("{progress}{count} — Click to view Export")
    }
}
#[test]
fn export_toolbar_formats_activity() {
    let preparing = ExportActivity { percent: None, count: 1, sends: false };
    assert_eq!(preparing.title(), "Exporting…");
    assert_eq!(preparing.tooltip(), "Exporting… — Click to view Export");

    let multiple = ExportActivity { count: 2, ..preparing };
    assert_eq!(multiple.title(), "Exporting (2)…");
    let rendering = ExportActivity { percent: Some(42), ..multiple };
    assert_eq!(rendering.title(), "Exporting 42%");
    assert_eq!(rendering.tooltip(), "Exporting · 42% · 2 exports — Click to view Export");
    let sending = ExportActivity { sends: true, ..rendering };
    assert_eq!((&*sending.title(), &*sending.tooltip()), ("Sending 42%", "Sending · 42% · 2 videos — Click to view Export"));
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtensionToolbarMod {
    pub target: String,
    pub hidden: Option<bool>,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub tooltip: Option<String>,
    pub badge: Option<String>,
    pub order: Option<i32>,
    /// "tools": the tool commands its segments show, in order.
    pub segments: Option<Vec<String>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionAddMenuItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub section: Option<String>,
    pub tooltip: Option<String>,
    pub command: String,
}
#[cfg(test)]
pub(super) fn toolbar_mods(mods: &[ExtensionToolbarMod]) -> Vec<ExtensionToolbarMod> {
    toolbar_mods_for(mods, &TOOLBAR_ORDER.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>())
}
pub(super) fn toolbar_mods_for(mods: &[ExtensionToolbarMod], base: &[String]) -> Vec<ExtensionToolbarMod> {
    let mut merged: Vec<ExtensionToolbarMod> = Vec::new();
    for patch in mods {
        if patch.target.eq_ignore_ascii_case("settings")
            || !base.contains(&patch.target)
        {
            continue;
        }
        if let Some(old) = merged.iter_mut().find(|item| item.target == patch.target) {
            old.hidden = patch.hidden.or(old.hidden);
            old.label = patch.label.clone().or(old.label.take());
            old.icon = patch.icon.clone().or(old.icon.take());
            old.tooltip = patch.tooltip.clone().or(old.tooltip.take());
            old.badge = patch.badge.clone().or(old.badge.take());
            old.order = patch.order.or(old.order);
            old.segments = patch.segments.clone().or(old.segments.take());
        } else {
            merged.push(patch.clone());
        }
    }
    merged
}
pub(super) fn toolbar_caption(
    patch: Option<&ExtensionToolbarMod>,
    fallback: impl FnOnce() -> String,
) -> Option<String> {
    let patch = patch.filter(|patch| patch.label.is_some() || patch.badge.is_some())?;
    let label = patch.label.clone().unwrap_or_else(fallback);
    Some(match patch.badge.as_deref().filter(|badge| !badge.is_empty()) {
        Some(badge) if label.is_empty() => badge.to_owned(),
        Some(badge) => format!("{label} ({badge})"),
        None => label,
    })
}
/// The `TOOLS` indices the Tools item shows: an extension's `segments`
/// (unknown and repeated tools dropped), else stock.
pub(super) fn tool_segments(mods: &[ExtensionToolbarMod]) -> Vec<isize> {
    let mut out: Vec<isize> = vec![];
    let wanted = mods
        .iter()
        .find(|patch| patch.target == "tools")
        .and_then(|patch| patch.segments.as_ref());
    for command in wanted.into_iter().flatten() {
        if let Some(i) = TOOLS.iter().position(|(c, ..)| c == command)
            && !out.contains(&(i as isize))
        {
            out.push(i as isize);
        }
    }
    if out.is_empty() {
        out = (0..STOCK_TOOLS as isize).collect();
    }
    out
}
pub(super) fn toolbar_hidden(mods: &[ExtensionToolbarMod], target: &str) -> bool {
    !crate::menu::is_here(target)
        || mods
            .iter()
            .any(|patch| patch.target == target && patch.hidden == Some(true))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolbarSpacerKind {
    Space,
    FlexibleSpace,
}
impl ToolbarSpacerKind {
    pub(super) fn from_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "space" => Some(Self::Space),
            "flexibleSpace" | "flexible" => Some(Self::FlexibleSpace),
            _ => None,
        }
    }

    pub(super) fn slot_id(self) -> &'static str {
        match self {
            Self::Space => SPACE,
            Self::FlexibleSpace => FLEXIBLE,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ToolbarSpacer {
    pub(super) kind: ToolbarSpacerKind,
    pub(super) zone: String,
    pub(super) order: i32,
}
pub(super) fn parse_control_custom_items(
    raw: &[serde_json::Value],
) -> (Vec<ExtensionToolbarItem>, Vec<ToolbarSpacer>) {
    let mut items = Vec::new();
    let mut spacers = Vec::new();
    for (idx, v) in raw.iter().enumerate() {
        if let Some(s) = v.as_str() {
            if let Some(kind) = ToolbarSpacerKind::from_str(s) {
                spacers.push(ToolbarSpacer {
                    kind,
                    zone: "after-add".into(),
                    order: idx as i32,
                });
            }
            continue;
        }
        if let Some(kind) = v
            .get("type")
            .and_then(|x| x.as_str())
            .and_then(ToolbarSpacerKind::from_str)
        {
            spacers.push(ToolbarSpacer {
                kind,
                zone: v
                    .get("zone")
                    .and_then(|x| x.as_str())
                    .unwrap_or("after-add")
                    .to_owned(),
                order: v
                    .get("order")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(idx as i64) as i32,
            });
            continue;
        }
        let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
            continue;
        };
        let icon = v.get("icon").and_then(|x| x.as_str()).map(str::to_owned);
        let label = match v.get("label").and_then(|x| x.as_str()) {
            Some(l) => l.to_owned(),
            None if icon.is_some() => String::new(),
            None => id.to_owned(),
        };
        let command = v
            .get("command")
            .and_then(|x| x.as_str())
            .unwrap_or(id)
            .to_owned();
        items.push(ExtensionToolbarItem {
            id: id.to_owned(),
            label,
            icon,
            tooltip: v
                .get("tooltip")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            active: v.get("active").and_then(|x| x.as_bool()).unwrap_or(false),
            badge: v.get("badge").and_then(|x| x.as_str()).map(str::to_owned),
            command,
            zone: v
                .get("zone")
                .and_then(|x| x.as_str())
                .unwrap_or("after-add")
                .to_owned(),
            order: v.get("order").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
            variant: v
                .get("variant")
                .and_then(|x| x.as_str())
                .unwrap_or("default")
                .to_owned(),
            disabled: v.get("disabled").and_then(|x| x.as_bool()).unwrap_or(false),
            menu: Vec::new(),
            group: v.get("group").and_then(|x| x.as_str()).map(str::to_owned),
            state_key: v.get("stateKey").and_then(|x| x.as_str()).map(str::to_owned),
        });
    }
    (items, spacers)
}
#[cfg(test)]
pub(super) fn resolve_toolbar_order(
    custom_order: Option<&[String]>,
    mods: &[ExtensionToolbarMod],
    spacers: &[ToolbarSpacer],
    present_items: &[String],
) -> Vec<String> {
    resolve_toolbar_order_from_base(&TOOLBAR_ORDER.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        custom_order, mods, spacers, present_items)
}
pub(super) fn resolve_toolbar_order_from_base(
    declaration: &[String],
    custom_order: Option<&[String]>,
    mods: &[ExtensionToolbarMod],
    spacers: &[ToolbarSpacer],
    present_items: &[String],
) -> Vec<String> {
    let has_item = |id: &str| present_items.iter().any(|p| p == id);
    let mut order: Vec<String> = match custom_order {
        None => {
            let mut base: Vec<String> = if declaration.iter().map(String::as_str).eq(TOOLBAR_ORDER) {
                toolbar_order(mods).into_iter().map(str::to_owned).collect()
            } else {
                let mut indexed: Vec<_> = declaration.iter().enumerate().filter(|(_, id)| id.as_str() != "settings").collect();
                indexed.sort_by_key(|(index, id)| mods.iter().find(|patch| patch.target.as_str() == id.as_str())
                    .and_then(|patch| patch.order).unwrap_or(*index as i32));
                indexed.into_iter().map(|(_, id)| id.clone()).chain(["settings".to_owned()]).collect()
            };
            base.retain(|id| matches!(id.as_str(), FLEXIBLE | SPACE) || has_item(id));
            base
        }
        Some(requested) => {
            let mut out = Vec::new();
            for raw in requested {
                match raw.as_str() {
                    "space" | SPACE => out.push(SPACE.to_owned()),
                    "flexibleSpace" | "flexible" | FLEXIBLE => out.push(FLEXIBLE.to_owned()),
                    id => {
                        if id.eq_ignore_ascii_case("toolbar.settings") {
                            continue;
                        }
                        let norm = if id.eq_ignore_ascii_case("settings") {
                            "settings"
                        } else {
                            id
                        };
                        if has_item(norm) && !out.iter().any(|existing| existing == norm) {
                            out.push(norm.to_owned());
                        }
                    }
                }
            }
            let remaining: Vec<String> = declaration
                .iter()
                .filter(|id| !id.starts_with('\0') && id.as_str() != "settings")
                .filter(|id| has_item(id) && !out.iter().any(|existing| existing == *id))
                .cloned()
                .collect();
            let mut trailing_remaining = Vec::new();
            for id in remaining {
                if id == "title" {
                    // Keep an omitted "title" anchored at the leading edge next to
                    // the window controls instead of cramming it before "settings".
                    out.insert(0, id);
                } else {
                    trailing_remaining.push(id);
                }
            }
            if let Some(settings_pos) = out.iter().position(|id| id == "settings") {
                for (offset, id) in trailing_remaining.into_iter().enumerate() {
                    out.insert(settings_pos + offset, id);
                }
            } else {
                out.extend(trailing_remaining);
                if has_item("settings") {
                    out.push("settings".to_owned());
                }
            }
            out
        }
    };

    let first_flex = order.iter().position(|id| id == FLEXIBLE);
    for (anchor, strip, offset) in [
        ("title", "extToolbarLeading", 1),
        ("tools", "extToolbarCenter", 0),
        ("add", "extToolbar", 1),
        ("settings", "extToolbarTrailing", 0),
    ] {
        if has_item(strip) && !order.iter().any(|id| id == strip) {
            if strip == "extToolbarLeading" {
                let title_pos = order.iter().position(|id| id == "title");
                let title_after_flex = title_pos
                    .zip(first_flex)
                    .is_some_and(|(tp, fp)| tp > fp);
                if title_after_flex {
                    // When title is pushed/centered after a flexible space, keep
                    // leading extension controls anchored at the leading edge.
                    order.insert(0, strip.to_owned());
                } else if let Some(pos) = title_pos {
                    order.insert(pos + 1, strip.to_owned());
                } else {
                    order.insert(0, strip.to_owned());
                }
            } else if let Some(pos) = order.iter().position(|id| id == anchor) {
                order.insert(pos + offset, strip.to_owned());
            } else if let Some(settings_pos) = order.iter().position(|id| id == "settings") {
                order.insert(settings_pos, strip.to_owned());
            } else {
                order.push(strip.to_owned());
            }
        }
    }

    // Drop leading flexible/fixed spacers that have no visible non-spacer items
    // before them (e.g. when a mod hides "tools" and "add" that sat before a
    // flexibleSpace), preventing a giant empty void next to the traffic lights.
    let mut seen_visible = false;
    order.retain(|id| {
        if matches!(id.as_str(), FLEXIBLE | SPACE) {
            seen_visible
        } else {
            if !toolbar_hidden(mods, id) {
                seen_visible = true;
            }
            true
        }
    });

    if !spacers.is_empty() {
        let mut sorted: Vec<&ToolbarSpacer> = spacers.iter().collect();
        sorted.sort_by_key(|s| s.order);
        let mut zone_offsets: HashMap<&str, usize> = HashMap::new();
        for spacer in sorted {
            let base = match spacer.zone.as_str() {
                "leading" => order
                    .iter()
                    .position(|id| id == "extToolbarLeading")
                    .or_else(|| order.iter().position(|id| id == "title"))
                    .map(|p| p + 1)
                    .unwrap_or(0),
                "center" => order
                    .iter()
                    .position(|id| id == "extToolbarCenter")
                    .map(|p| p + 1)
                    .or_else(|| order.iter().position(|id| id == "tools"))
                    .unwrap_or(0),
                "after-add" => order
                    .iter()
                    .position(|id| id == "extToolbar")
                    .or_else(|| order.iter().position(|id| id == "add"))
                    .map(|p| p + 1)
                    .unwrap_or(order.len()),
                "trailing" => order
                    .iter()
                    .position(|id| id == "extToolbarTrailing")
                    .map(|p| p + 1)
                    .or_else(|| order.iter().position(|id| id == "settings"))
                    .unwrap_or(order.len()),
                "start" => 0,
                "end" => order
                    .iter()
                    .position(|id| id == "settings")
                    .unwrap_or(order.len()),
                other => order
                    .iter()
                    .position(|id| id == other)
                    .map(|p| p + 1)
                    .unwrap_or(order.len()),
            };
            let count = zone_offsets.entry(spacer.zone.as_str()).or_insert(0);
            let at = (base + *count).min(order.len());
            order.insert(at, spacer.kind.slot_id().to_owned());
            *count += 1;
        }
    }

    if has_item("settings") && !order.iter().any(|id| id == "settings") {
        order.push("settings".to_owned());
    }

    order
}
pub(super) fn toolbar_order(mods: &[ExtensionToolbarMod]) -> Vec<&'static str> {
    let mut positions: Vec<_> = TOOLBAR_ORDER[..TOOLBAR_ORDER.len() - 1]
        .iter()
        .enumerate()
        .collect();
    positions.sort_by_key(|(i, id)| {
        mods.iter()
            .find(|patch| patch.target == **id)
            .and_then(|patch| patch.order)
            .unwrap_or(*i as i32)
    });
    positions
        .into_iter()
        .map(|(_, id)| *id)
        .chain(["settings"])
        .collect()
}
/// Layer 1: a window toolbar item contributed by a v4 extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionToolbarItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub tooltip: String,
    pub active: bool,
    pub badge: Option<String>,
    pub command: String,
    pub zone: String,
    pub order: i32,
    pub variant: String,
    pub disabled: bool,
    pub menu: Vec<ExtensionMenuItem>,
    /// Items sharing a group draw as one capsule of segments (Final Cut's
    /// toolbar clusters), in order.
    pub group: Option<String>,
    /// `"panels.<id>"`: lit while that panel is in the window.
    pub state_key: Option<String>,
}
/// Layer 1: a macOS menu bar item contributed by a v4 extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionMenuItem {
    pub separator: bool,
    pub label: String,
    pub icon: Option<String>,
    pub key: Option<String>,
    pub checked: bool,
    pub disabled: bool,
    pub command: Option<String>,
    pub submenu: Vec<ExtensionMenuItem>,
}
/// Layer 1: a group of menu items targeting a top-level macOS menu name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionMenuSection {
    pub menu_name: String,
    pub items: Vec<ExtensionMenuItem>,
}
/// Status for the co-editing chip, project tab and Agent tooltip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentStatus {
    pub working: bool,
    pub attention: bool,
    pub unread: bool,
    pub failed: bool,
    /// The run in view's last turn was stopped by the person.
    pub stopped: bool,
    /// `m:ss` of the run in view, for the tooltip.
    pub elapsed: Option<String>,
    pub background: usize,
    pub progress: Option<String>,
    pub additional_runs: usize,
    pub paused: bool,
    pub held: bool,
    pub undo_document: Option<u64>,
    pub undo_available: bool,
    pub undo_feedback: Option<&'static str>,
}
impl AgentStatus {
    pub const UNDOING: &'static str = "Undoing…";
    pub const UNDONE: &'static str = "Undone";
    pub fn tooltip(&self) -> String {
        if self.attention {
            "Agent needs your answer".into()
        } else if self.failed {
            "Agent run failed".into()
        } else if self.stopped && !self.working {
            "Agent run stopped".into()
        } else if self.unread {
            "Agent finished · unread reply".into()
        } else if self.working {
            match &self.elapsed {
                Some(e) => format!("Agent is working · {e}"),
                None => "Agent is working".into(),
            }
        } else {
            "Ask the Agent".into()
        }
    }
}
/// The toolbar's task pill (v1's TaskPill, which showed imports): a ring
/// filling with the share done and its percentage, a turning arc while the
/// share is unknown, a check and "Done" once it ends; its menu says what
/// runs and offers Cancel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskStatus {
    /// "Importing 3 of 12"; empty: no task, the pill hides.
    pub title: String,
    /// The file being read.
    pub detail: String,
    /// The share done (0 to 1), when known.
    pub progress: Option<f32>,
    pub finished: bool,
    /// The Cancel row's label and command, while it can be cancelled.
    pub cancel: Option<(String, String)>,
}
impl TaskStatus {
    /// The pill's own text: the share done, or "Done".
    pub fn pill(&self) -> String {
        if self.finished {
            "Done".into()
        } else {
            self.progress
                .map(|p| format!("{}%", (p.clamp(0., 1.) * 100.).round() as u32))
                .unwrap_or_default()
        }
    }
    /// What VoiceOver and the tooltip say.
    pub fn spoken(&self) -> String {
        if self.finished {
            return "Tasks finished".into();
        }
        match self.progress {
            Some(_) => format!("{}, {}", self.title, self.pill()),
            None => self.title.clone(),
        }
    }
}
/// Toolbar subtitle for a document: `Saving…` while a save runs, else
/// `Edited` when there are unsaved changes, else nothing.
pub fn document_subtitle(edited: bool, saving: bool) -> &'static str {
    if saving {
        "Saving…"
    } else if edited {
        "Edited"
    } else {
        ""
    }
}
#[derive(Clone, Default)]
pub(crate) struct NativePanelGeometry {
    pub bodies: Vec<(String, crate::layout::Rect)>,
    pub clips: Vec<(String, crate::layout::Rect)>,
    pub fades: Vec<(String, [f64; 2])>,
}
/// One of the editor's panels inside the extension panel that has the window.
pub struct PanelSlot {
    pub id: String,
    /// The extension panel it is in.
    pub owner: String,
    pub focus: gpui::FocusHandle,
    /// Where it was last laid out, in window points.
    pub bounds: Rc<Cell<crate::layout::Rect>>,
}
/// Static palette rows: every menu command (including display-only menus,
/// tools, rows with arguments and the commands that have no menu row here)
/// plus workspace presets. Dynamic rows are added when it opens.
pub(super) fn base_choices() -> Vec<Choice> {
    menu::palette_rows()
        .into_iter()
        // A row is listed under the menu it lives in.
        .map(|(title, command, label)| Choice::new(label, command).within(title))
        .collect()
}
/// Palette command → shortcut glyphs, preferring menu accelerators, then the
/// first non-Control W1 chord (the Control aliases are the same command).
pub(super) fn shortcut_glyphs() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for i in menu::menus()
        .into_iter()
        .flat_map(|(_, i)| i)
        .chain(menu::tools())
        .chain(menu::timeline_tools())
        .chain(menu::extras().into_iter().map(|(_, i)| i))
    {
        if !i.chord.is_empty() {
            map.entry(menu::palette_command(&i.command, &i.args))
                .or_insert_with(|| menu::glyphs(&i.chord));
        }
    }
    for b in crate::keymap::current() {
        if !b.chord.starts_with("ctrl+") {
            map.entry(menu::palette_command(&b.command, &b.args))
                .or_insert_with(|| menu::glyphs(&b.chord));
        }
    }
    map
}
/// Context-menu rows as `agent_menu` items (preorder, separators included).
pub(super) fn menu_model(items: &[MenuEntry]) -> Vec<serde_json::Value> {
    items
        .iter()
        .map(|e| {
            serde_json::json!({"label": e.label, "enabled": e.enabled, "checked": e.checked,
                "children": menu_model(&e.children)})
        })
        .collect()
}
pub(super) fn entry_at(items: &[MenuEntry], index: usize) -> Option<&MenuEntry> {
    fn find<'a>(items: &'a [MenuEntry], index: usize, next: &mut usize) -> Option<&'a MenuEntry> {
        for item in items {
            if *next == index {
                return Some(item);
            }
            *next += 1;
            if let Some(found) = find(&item.children, index, next) {
                return Some(found);
            }
        }
        None
    }
    find(items, index, &mut 0)
}
/// The project name's menu in the bar (one project per window): Home, Open,
/// New Project, a new window, Recent (names only, the one shown left out),
/// Rename, reveal and Close Project, which closes to Home.
pub fn project_menu_entries(current: &str, recent: &[(String, String)]) -> Vec<MenuEntry> {
    project_menu_entries_with(current, recent, None)
}
/// Powermove's project menu, as `chrome.toolbar.projectMenu` items.
pub(super) fn default_project_menu() -> Vec<serde_json::Value> {
    use serde_json::json;
    vec![
        json!({"builtin": "home"}),
        json!({"builtin": "open"}),
        json!({"builtin": "newProject"}),
        json!({"builtin": "newWindow"}),
        json!({"separator": true}),
        json!({"builtin": "recent"}),
        json!({"separator": true}),
        json!({"builtin": "rename"}),
        json!({"builtin": "revealInFinder"}),
        json!({"builtin": "projectHistory"}),
        json!({"separator": true}),
        json!({"builtin": "close"}),
    ]
}
/// The project name's menu with `chrome.toolbar.projectMenu` applied: its
/// own items (builtins, separators, custom commands) and the Recent block's
/// visibility and length. `None` is Powermove's menu.
pub fn project_menu_entries_with(
    current: &str,
    recent: &[(String, String)],
    menu: Option<&crate::control_plane::ProjectMenuOverride>,
) -> Vec<MenuEntry> {
    let count = menu
        .and_then(|m| m.recent_count)
        .map_or(PROJECT_MENU_RECENT, usize::from);
    let show_recent = menu.and_then(|m| m.recent) != Some(false);
    let defaults;
    let items: &[serde_json::Value] = match menu.and_then(|m| m.items.as_ref()) {
        Some(items) => items,
        None => {
            defaults = default_project_menu();
            &defaults
        }
    };
    let separator = |entries: &mut Vec<MenuEntry>| {
        // Never a leading or a doubled separator.
        if entries.last().is_some_and(|e: &MenuEntry| !e.label.is_empty()) {
            entries.push(MenuEntry::separator());
        }
    };
    let mut entries = Vec::new();
    for item in items {
        if item.get("separator").and_then(serde_json::Value::as_bool) == Some(true) {
            separator(&mut entries);
            continue;
        }
        let label = item.get("label").and_then(serde_json::Value::as_str);
        if let Some(builtin) = item.get("builtin").and_then(serde_json::Value::as_str) {
            let (default_label, command) = match builtin {
                "home" => ("Home", "projects"),
                "open" => ("Open…", "open"),
                "newProject" => ("New Project", "newProject"),
                "newWindow" => ("New Window", "newWindow"),
                "rename" => ("Rename Project…", "renameProject"),
                #[cfg(not(target_os = "macos"))]
                "revealInFinder" => ("Show in Folder", "revealProject"),
                #[cfg(target_os = "macos")]
                "revealInFinder" => ("Show in Finder", "revealProject"),
                "projectHistory" => ("Project History…", "projectHistory"),
                "projectSettings" => ("Project Settings…", "projectSettings"),
                "export" => ("Export…", "export"),
                "close" => ("Close Project", "closeProject"),
                "recent" => {
                    let others: Vec<&(String, String)> = recent
                        .iter()
                        .filter(|(_, name)| name != current)
                        .take(count)
                        .collect();
                    if show_recent && !others.is_empty() {
                        entries.push(MenuEntry {
                            enabled: false,
                            ..MenuEntry::item(label.unwrap_or("Recent").to_owned(), "")
                        });
                        for (id, name) in others {
                            entries.push(MenuEntry::item(
                                name.clone(),
                                format!("openRecentProject:{id}"),
                            ));
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            entries.push(MenuEntry::item(label.unwrap_or(default_label).to_owned(), command));
            continue;
        }
        if let (Some(label), Some(command)) =
            (label, item.get("command").and_then(serde_json::Value::as_str))
            && is_protected_command(command).is_none()
        {
            entries.push(MenuEntry::item(label.to_owned(), command.to_owned()));
        }
    }
    while entries.last().is_some_and(|e| e.label.is_empty()) {
        entries.pop();
    }
    entries
}
/// How many recent projects the name's menu lists.
pub const PROJECT_MENU_RECENT: usize = 5;
/// The shortcut a project-menu row shows (the main menu's own).
pub(super) fn project_menu_chord(command: &str) -> Option<&'static str> {
    Some(match command {
        "projects" => "Command+P",
        "open" => "Command+O",
        "newProject" => "Command+Alt+N",
        "newWindow" => "Command+Shift+N",
        "closeTab" | "closeProject" => "Command+W",
        _ => return None,
    })
}
pub(super) fn toolbar_click_command(command: &str, double_click: bool) -> &str {
    if command == "toolAnchor" && double_click {
        "centerAnchor"
    } else {
        command
    }
}
pub(super) fn load_provider_state(path: Option<&Path>) -> BTreeMap<String, bool> {
    path.and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
pub(super) fn save_provider_state(path: &Path, provider: &str, expanded: bool) -> std::io::Result<()> {
    let mut saved = load_provider_state(Some(path));
    saved.insert(provider.to_owned(), expanded);
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = std::fs::write(&temp, serde_json::to_vec(&saved)?)
        .and_then(|_| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}
pub(super) fn toolbar_top_inset(measured: f32, fullscreen: bool, has_toolbar: bool, m: &pm_design::Metrics) -> f32 {
    if fullscreen {
        if has_toolbar {
            measured.max(m.toolbar)
        } else {
            measured.max(m.dock_gap)
        }
    } else {
        measured.max(0.)
    }
}
/// A row of the composition flowchart.
#[derive(Clone, Debug)]
pub enum FlowchartRow {
    Heading(String),
    Empty(String),
    Composition {
        id: String,
        name: String,
        current: bool,
    },
}
/// The strip's page cells (window, place, title, lit): this window's pages,
/// then the other tabs' pages it does not have. A page is one cell for the
/// group, the front tab's when it has it open: two tabs with the Store open
/// show one Store cell, not two.
pub(super) fn strip_pages(
    own: isize,
    own_pages: &[(String, String)],
    shown: Option<usize>,
    others: &[(isize, Vec<(String, String)>)],
) -> Vec<(isize, usize, String, bool)> {
    let mut seen: Vec<&str> = vec![];
    let mut cells = vec![];
    for (i, (id, title)) in own_pages.iter().enumerate() {
        seen.push(id);
        cells.push((own, i, title.clone(), shown == Some(i)));
    }
    for (number, pages) in others {
        for (i, (id, title)) in pages.iter().enumerate() {
            if !seen.contains(&id.as_str()) {
                seen.push(id);
                cells.push((*number, i, title.clone(), false));
            }
        }
    }
    cells
}
/// `TOOLS` indices (and stock segments) of the tools with variant menus.
pub(super) const SHAPE_SEGMENT: isize = 2;
/// The Select segment also holds the timeline's edit tools
/// (`menu::TIMELINE_TOOLS`); its symbol follows the active one, as the Shape
/// segment's follows its variant.
pub(super) const SELECT_SEGMENT: isize = 0;
/// Segments with a variants menu and its chevron.
pub(super) const VARIANT_SEGMENTS: [isize; 2] = [SELECT_SEGMENT, SHAPE_SEGMENT];
/// A toolbar tool segment's width, before its optional menu indicator.
pub(super) const TOOL_SEGMENT: f64 = 34.;
/// One open project in the toolbar's tab strip.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tab {
    pub(super) window: isize,
    pub(super) title: String,
    pub(super) edited: bool,
    pub(super) selected: bool,
    /// The project's file, when it has one (the window's represented URL).
    pub(super) file: Option<String>,
}
/// Whether another tab's different title starts and ends as `title` does, so
/// cutting both in the middle would show the same text.
pub(super) fn alike_ends(title: &str, tabs: &[Tab]) -> bool {
    const ENDS: usize = 8;
    let ends = |t: &str| {
        let chars: Vec<char> = t.chars().collect();
        let n = chars.len();
        (
            chars[..ENDS.min(n)].iter().collect::<String>(),
            chars[n.saturating_sub(ENDS)..].iter().collect::<String>(),
        )
    };
    let mine = ends(title);
    tabs.iter()
        .any(|t| t.title != title && ends(&t.title) == mine)
}
/// What a tab shows when its name would read like another tab's however it
/// is cut (copies: "Accept — Recovered — Native", "Accept — Native"): the
/// name from the word where the two part, after an ellipsis, so the part
/// that tells them apart is what shows. `None`: the name as it is.
/// What a tab's cell says, and whether it is cut at its end (else in the
/// middle). Names that read alike show from where they part; a name another
/// tab has exactly leads with what tells the two apart: its file's name, or
/// the folder it is in when the file names are the same too.
pub(super) fn tab_label(tab: &Tab, tabs: &[Tab]) -> (String, bool) {
    if let Some(distinct) = distinct_title(&tab.title, tabs) {
        return (distinct, true);
    }
    let twins: Vec<&Tab> = tabs
        .iter()
        .filter(|t| t.window != tab.window && t.title == tab.title)
        .collect();
    if twins.is_empty() {
        return (tab.title.clone(), false);
    }
    fn path(t: &Tab) -> Option<&std::path::Path> {
        t.file.as_deref().map(std::path::Path::new)
    }
    let stem = |t: &Tab| {
        path(t)
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
    };
    let folder = |t: &Tab| {
        path(t)
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
    };
    let hint = match stem(tab) {
        Some(own)
            if twins
                .iter()
                .all(|t| stem(t).as_deref() != Some(own.as_str())) =>
        {
            Some(own)
        }
        _ => folder(tab).filter(|own| {
            twins
                .iter()
                .all(|t| folder(t).as_deref() != Some(own.as_str()))
        }),
    };
    match hint {
        Some(hint) => (format!("{hint} · {}", tab.title), true),
        // Projects of the library (no file) named alike: the later ones in
        // the strip say which they are, as copies are numbered.
        None => {
            let place = tabs
                .iter()
                .filter(|t| t.title == tab.title)
                .position(|t| t.window == tab.window)
                .unwrap_or(0);
            if place == 0 {
                (tab.title.clone(), false)
            } else {
                (format!("{} ({})", tab.title, place + 1), false)
            }
        }
    }
}
/// A tab's tooltip: its whole name, and where the project is: its file's
/// full path, or the library.
pub(super) fn tab_tooltip(tab: &Tab) -> String {
    match &tab.file {
        Some(file) => format!("{}\n{file}", tab.title),
        None => format!("{}\nLibrary", tab.title),
    }
}
pub(super) fn distinct_title(title: &str, tabs: &[Tab]) -> Option<String> {
    if !alike_ends(title, tabs) {
        return None;
    }
    let chars: Vec<char> = title.chars().collect();
    let shared = tabs
        .iter()
        .filter(|t| t.title != title && alike_ends(&t.title, tabs))
        .map(|t| {
            chars
                .iter()
                .zip(t.title.chars())
                .take_while(|(a, b)| **a == *b)
                .count()
        })
        .max()?;
    // Back to the start of the word where they part.
    let start = chars[..shared.min(chars.len())]
        .iter()
        .rposition(|c| c.is_whitespace())
        .map_or(0, |i| i + 1);
    (start > 0).then(|| format!("…{}", chars[start..].iter().collect::<String>()))
}
/// The tab spec shared with panel stacks (`pm_design::tab`), in AppKit's units.
/// Widest a project tab grows; its title truncates in the middle.
pub(super) const TAB_MAX: f64 = pm_design::tab::MAX as f64;
/// How far above or below the strip a dragged tab tears off into a window.
pub(super) const TAB_TEAR: f64 = 36.;
/// How far down from a window's top edge its tab strip takes a dropped tab:
/// the toolbar's height.
pub(super) const STRIP_REACH: f64 = 52.;
/// Narrowest a long title's tab gets: enough of a name to tell projects apart.
pub(super) const TAB_MIN: f64 = pm_design::tab::MIN as f64;
/// Between the strip's cells.
pub(super) const TAB_GAP: f64 = pm_design::tab::GAP as f64;
/// A cell's corner, concentric with the toolbar's glass.
pub(super) const TAB_RADIUS: f64 = 8.;
/// A title stands this far inside each end of its tab.
pub(super) const TAB_PAD: f64 = pm_design::tab::PAD as f64;
/// An edited project's dot before its title, and the space after the dot.
pub(super) const TAB_DOT: f64 = 6.;
pub(super) const TAB_DOT_GAP: f64 = 6.;
/// The close button: its side, how far it stands from the tab's trailing
/// end, and how much of the title fades out before it.
pub(super) const TAB_CLOSE: f64 = pm_design::tab::CLOSE as f64;
pub(super) const TAB_CLOSE_PAD: f64 = pm_design::tab::CLOSE_PAD as f64;
pub(super) const TAB_FADE: f64 = pm_design::tab::FADE as f64;
/// Leave room for the indicator beside a full-size toolbar glyph. The
/// segment has this same width reserved for its indicator hit target.
pub(crate) const SEGMENT_MENU_INDICATOR: f64 = 12.;
/// Where the strip starts before the toolbar has laid it out (after the
/// window buttons), the tools' width before they exist, and the clear space
/// kept between the strip and the tools.
pub(super) const TAB_LEADING: f64 = 92.;
pub(super) const TAB_TOOLS: f64 =
    TOOL_SEGMENT * STOCK_TOOLS as f64 + SEGMENT_MENU_INDICATOR * VARIANT_SEGMENTS.len() as f64;
pub(super) const TAB_CLEAR: f64 = 16.;
/// How far the pointer travels on a tab before it is a drag, not a click.
pub(super) const TAB_DRAG_SLOP: f64 = 4.;
/// Between a toolbar cluster's segment commands in its identifier.
pub(super) const GROUP_SEPARATOR: char = '\u{1e}';
/// A toolbar control's identifier read back as its command and arguments.
pub(super) fn command_and_args(id: &str) -> (String, Vec<serde_json::Value>) {
    let Some((name, json)) = id.split_once(COMMAND_ARGS) else {
        return (id.to_owned(), vec![]);
    };
    let args = match serde_json::from_str::<serde_json::Value>(json) {
        Ok(serde_json::Value::Array(items)) => items,
        Ok(other) => vec![other],
        Err(_) => vec![],
    };
    (name.to_owned(), args)
}
/// Separates a toolbar control's command from its arguments in the
/// identifier `extToolbarAct:` reads (`command` + this + JSON).
pub(super) const COMMAND_ARGS: char = '\u{1f}';
