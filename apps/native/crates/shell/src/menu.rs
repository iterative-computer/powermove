//! One menu model for AppKit and table verification.
use serde::{Deserialize, Serialize};
use serde_json::json;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Equivalent {
    pub id: String,
    pub accelerator: String,
    pub command: String,
    pub label: String,
}
pub fn equivalents() -> Vec<Equivalent> {
    equivalents_ref().to_vec()
}
fn equivalents_ref() -> &'static [Equivalent] {
    static EQUIVALENTS: std::sync::OnceLock<Vec<Equivalent>> = std::sync::OnceLock::new();
    EQUIVALENTS.get_or_init(|| {
        serde_json::from_str(include_str!("../data/menu-equivalents.json")).unwrap()
    })
}
/// A command whose key the menu bar itself matches (Save, Undo). A key the
/// person records for it becomes the menu item's own (`menus`).
pub fn is_equivalent(command: &str) -> bool {
    equivalent_accelerator(command).is_some()
}
/// The system's own items (Hide, Hide Others, Quit): their keys are macOS's
/// and are never changed.
pub fn is_fixed(command: &str) -> bool {
    matches!(command, "hide" | "hideOthers" | "quit")
}
/// The key a menu-bar command has when the person has not changed it.
pub fn equivalent_accelerator(command: &str) -> Option<String> {
    let command = if command == "closeProject" { "closeTab" } else { command };
    equivalents_ref()
        .iter()
        .find(|e| e.command == command)
        .map(|e| e.accelerator.clone())
}
#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    pub command: String,
    pub chord: String,
    pub role: Option<&'static str>,
    /// Command arguments, as in the W1 registry row the chord comes from.
    pub args: Vec<serde_json::Value>,
}
impl Item {
    fn command(label: &str, command: &str, chord: &str) -> Self {
        Self {
            label: label.into(),
            command: command.into(),
            chord: chord.into(),
            role: None,
            args: vec![],
        }
    }
    /// A registry command, showing the shipped keymap's chord for it.
    fn registered(
        keymap: &[crate::keyboard::Binding],
        label: &str,
        command: &str,
        args: serde_json::Value,
    ) -> Self {
        let args = args.as_array().cloned().unwrap_or_default();
        let chord = keymap
            .iter()
            .find(|b| b.command == command && b.args == args)
            .map(|b| b.chord.as_str())
            .unwrap_or_default();
        Self {
            args,
            ..Self::command(label, command, chord)
        }
    }
    fn role(label: &str, role: &'static str, chord: &str) -> Self {
        Self {
            role: Some(role),
            ..Self::command(label, role, chord)
        }
    }
}
/// The Quit item's action, answered by the app's quit delegate.
pub const QUIT_ACTION: &str = "pmQuit:";
/// Menus (and submenus, by their item command) whose key equivalents are shown
/// but never matched by AppKit. Their shortcuts come from the W1 registry and are
/// resolved only by the shell's ordered key resolver, so a declined key replays
/// to the focused control (typing `v` in a field) instead of firing a menu item.
pub const DISPLAY_ONLY: [&str; 5] = ["Layer", "Timeline", "tools", "timelineTools", "view3d"];
/// Commands that act on the app, not on the window a sheet covers: they stay
/// in the menu while a sheet is up, as in other Mac apps. Every other command
/// waits for the sheet. The Edit commands stay for the sheet's own fields
/// (the shell drops one that no field takes).
pub const BESIDE_SHEET: [&str; 11] = [
    "settings",
    "newWindow",
    "nextTab",
    "previousTab",
    "errorLog",
    "panelLibrary",
    "backgroundTasks",
    "checkForUpdates",
    "whatsNew",
    "help",
    "contactSupport",
];
/// Whether `command` stays in the menu while a sheet is up. The Edit
/// commands (Undo, Cut, Copy, Paste, Select All) stay only while one of the
/// sheet's own fields is being edited (`field_editing`): the project under
/// the sheet never takes them.
pub fn runs_beside_sheet(command: &str, field_editing: bool) -> bool {
    BESIDE_SHEET.contains(&command) || (field_editing && command.starts_with("context"))
}
/// The commands that close what is in front (⌘W, ⇧⌘W).
pub const CLOSES: [&str; 3] = ["closeTab", "closeWindow", "closeProject"];
/// Whether a close command closes the key window itself instead of going to
/// the editor: a closable window of its own (Settings, Error Log, the
/// library, a popped-out viewer). An editor window takes the command, and
/// so does the editor behind an attached window (a sheet, a palette, a
/// field menu).
pub fn closes_in_front(editor: bool, attached: bool, closable: bool) -> bool {
    !editor && !attached && closable
}
/// What the menu bar sends for a row a storyboard in front answers itself,
/// with the row's command: the board undoes, copies, selects, restacks and
/// zooms, and the project behind it hears none of it.
pub const STORYBOARD_EDIT: &str = "storyboard.edit";
/// The Edit and View rows a storyboard in front answers itself: its
/// board's undo, clipboard, selection, stacking and zoom.
pub const STORYBOARD_ROWS: [&str; 17] = [
    "contextUndo",
    "contextRedo",
    "contextCut",
    "contextCopy",
    "contextPaste",
    "delete",
    "contextSelectAll",
    "deselect",
    "duplicate",
    "bringForward",
    "sendBackward",
    "bringToFront",
    "sendToBack",
    "zoomIn",
    "zoomOut",
    "actualSize",
    "fitComposition",
];
const STORYBOARD_ZOOM: [(&str, &str, &str); 6] = [
    ("Zoom In", "storyboard.zoomIn", "cmd+="),
    ("Zoom Out", "storyboard.zoomOut", "cmd+-"),
    ("", "storyboard.zoomDivider", ""),
    ("Zoom to Fit", "storyboard.zoomFit", "shift+1"),
    ("Zoom to Selection", "storyboard.zoomSelection", "shift+2"),
    ("Zoom to 100%", "storyboard.zoomActual", "cmd+0"),
];
const STORYBOARD_COMMANDS: [(&str, &str); 11] = [
    ("Choose Files…", "storyboard.insertFiles"),
    ("YouTube Video…", "storyboard.insertYouTube"),
    ("Generate Image…", "storyboard.generate"),
    ("", ""),
    ("Bring to Front", "bringToFront"),
    ("Bring Forward", "bringForward"),
    ("Send Backward", "sendBackward"),
    ("Send to Back", "sendToBack"),
    ("", ""),
    ("Show Resolved Comments", "storyboard.showResolved"),
    ("Create Project", "storyboard.createProject"),
];

pub(crate) fn native_menus() -> Vec<(&'static str, Vec<Item>)> {
    let mut menus = menus();
    if let Some(view) = menus.iter().position(|(title, _)| *title == "View") {
        menus[view].1.splice(0..0, STORYBOARD_ZOOM.map(|(label, command, chord)| Item::command(label, command, chord)));
        menus.insert(view, ("Storyboard", STORYBOARD_COMMANDS.map(|(label, command)| Item::command(label, command, "")).into()));
    }
    menus
}

pub(crate) fn menu_context(title: &str) -> Option<bool> {
    match title {
        "Storyboard" => Some(true),
        "Composition" | "Layer" | "Timeline" | "Playback" => Some(false),
        _ => None,
    }
}

pub(crate) fn view_context(command: &str) -> Option<bool> {
    if STORYBOARD_ZOOM.iter().any(|(_, name, _)| *name == command) {
        Some(true)
    } else if matches!(command, "zoomIn" | "zoomOut" | "actualSize" | "fitComposition" | "fitView" | "viewer.zoom200") {
        Some(false)
    } else {
        None
    }
}
/// A row's title where a storyboard in front changes what it acts on (the
/// board duplicates its elements, not a project's layers): the board's
/// word while one is in front, the row's own otherwise.
pub fn storyboard_title(command: &str, storyboard: bool) -> Option<String> {
    match command {
        "duplicate" if storyboard => Some("Duplicate".into()),
        "duplicate" => equivalents_ref().iter().find(|e| e.command == command).map(|e| e.label.clone()),
        _ => None,
    }
}
/// The app's rows, which run as ever with a storyboard in front: Settings,
/// a new document or window, opening one, the window's tabs, the palette,
/// Help. Every other row acts on the project behind the board, so it dims.
const STORYBOARD_APP_ROWS: [&str; 29] = [
    "settings",
    "checkForUpdates",
    "whatsNew",
    "newProject",
    "newStoryboard",
    "newWindow",
    "newFile",
    "newExtension",
    "open",
    "openRecent",
    "projects",
    "closeTab",
    "closeWindow",
    "keyboardShortcuts",
    "palette",
    "fieldMenu",
    "look.reset",
    "newTab",
    "nextTab",
    "previousTab",
    "moveTabToNewWindow",
    "mergeAllWindows",
    "store",
    "backgroundTasks",
    "errorLog",
    "migrationReport",
    "help",
    "contactSupport",
    "welcomeIntro",
];
/// What a row of the menu bar or the palette does with a storyboard in
/// front of its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WithStoryboard {
    /// The board answers it (`STORYBOARD_EDIT`).
    Board,
    /// The app's: it runs as ever.
    App,
    /// The project's, behind the board: it dims and does nothing.
    Project,
}
pub fn with_storyboard(command: &str) -> WithStoryboard {
    if storyboard_row(command) {
        WithStoryboard::Board
    } else if storyboard_dims().contains(command) {
        WithStoryboard::Project
    } else {
        WithStoryboard::App
    }
}

pub(crate) fn storyboard_row(command: &str) -> bool {
    !command.is_empty() && (STORYBOARD_ROWS.contains(&command)
        || STORYBOARD_ZOOM.iter().any(|(title, name, _)| !title.is_empty() && *name == command)
        || (command != "storyboard.createProject" && STORYBOARD_COMMANDS.iter().any(|(_, name)| *name == command)))
}
/// The rows that dim while a storyboard is in front: every row of the menu
/// bar (its submenus' too) but the app's and those the board answers.
pub fn storyboard_dims() -> &'static std::collections::BTreeSet<String> {
    static DIMS: std::sync::OnceLock<std::collections::BTreeSet<String>> = std::sync::OnceLock::new();
    DIMS.get_or_init(|| {
        menus()
            .into_iter()
            .flat_map(|(_, items)| items)
            .chain(new_file())
            .chain(tools())
            .chain(timeline_tools())
            .chain(new_layers())
            .chain(new3d())
            .chain(view3d())
            .filter(|i| i.role.is_none() && !i.command.is_empty())
            .map(|i| i.command)
            .filter(|c| !STORYBOARD_APP_ROWS.contains(&c.as_str()) && !STORYBOARD_ROWS.contains(&c.as_str()))
            .collect()
    })
}
/// The keys the app keeps while a storyboard is in front: every other key
/// the keymap binds is the project's, so it declines and reaches the
/// board's canvas, as typing reaches a field. (Escape still leaves a field.)
pub fn storyboard_keeps_key(command: &str) -> bool {
    matches!(
        command,
        "settings"
            | "palette"
            | "fieldMenu"
            | "newProject"
            | "newStoryboard"
            | "newWindow"
            | "open"
            | "projects"
            | "blurField"
            | "quit"
    )
}
/// Commands whose items get a dynamic submenu (rebuilt when opened).
pub const SUBMENUS: [&str; 9] = [
    "openRecent",
    "workspaces",
    "panels",
    "tools",
    "timelineTools",
    "new3d",
    "newLayers",
    "newFile",
    "view3d",
];
pub fn new_file() -> Vec<Item> {
    vec![Item::command("Extension…", "newExtension", "")]
}
/// The View ▸ Tools submenu, with shortcuts from the active keymap.
pub fn tools() -> Vec<Item> {
    let keymap = crate::keymap::current();
    [
        ("Select", "toolSelect"),
        ("Hand", "toolHand"),
        ("Zoom", "toolZoom"),
        ("Rotate", "toolRotate"),
        ("Anchor Point", "toolAnchor"),
        ("Shape", "toolShape"),
        ("Pen", "toolPen"),
        ("Move Points", "vector.enter"),
        ("Bend", "toolBend"),
        ("Cut Path", "toolCut"),
        ("Text", "toolText"),
    ]
    .iter()
    .map(|(l, c)| Item::registered(&keymap, l, c, json!([])))
    .collect()
}
/// The native timeline's persistent edit tools: command, label, the key the
/// timeline answers, glyph, the row's tooltip. Timeline ▸ Tools and the
/// toolbar's Select segment list them.
pub const TIMELINE_TOOLS: [(&str, &str, &str, &str, &str); 3] = [
    ("timeline.tool:selection", "Select", "V", "cursorarrow", ""),
    ("timeline.tool:split", "Blade", "C", "timeline.blade", ""),
    (
        "timeline.tool:roll",
        "Roll",
        "",
        "timeline.trim",
        "Or ⌥-drag a cut with the Select tool",
    ),
];
/// The native timeline's edit tools in Timeline ▸ Tools, displaying shortcuts from the active keymap.
pub fn timeline_tools() -> Vec<Item> {
    let keymap = crate::keymap::current();
    let item = |label: &str, command: &str, fallback: Option<&str>| {
        let mut row = Item::registered(&keymap, label, command, json!([]));
        if row.chord.is_empty()
            && let Some(alt) = fallback
        {
            row.chord = Item::registered(&keymap, label, alt, json!([])).chord;
        }
        row
    };
    vec![
        item("Select", "timeline.tool:selection", Some("toolSelect")),
        item("Blade", "timeline.tool:split", None),
        item("Ripple Edit", "timeline.tool:ripple", None),
        item("Roll", "timeline.tool:roll", None),
        item("Slip", "timeline.tool:slip", None),
        item("Slide", "timeline.tool:slide", None),
    ]
}
/// Items of View ▸ 3D (3d-studio.md §2): the viewer's 3D group as menu items,
/// in the bar's order (command `studio.view`, arguments `[group, value]`).
/// Empty labels are separators.
pub fn view3d() -> Vec<Item> {
    let keymap = crate::keymap::current();
    [
        ("Camera", "look", "camera"),
        ("Free View", "look", "free"),
        ("", "", ""),
        // Blender's numpad views (the number row stands in, as Emulate
        // Numpad), Frame Selected (numpad .) and Align Camera to View.
        ("Front", "nav", "front"),
        ("Back", "nav", "back"),
        ("Right", "nav", "right"),
        ("Left", "nav", "left"),
        ("Top", "nav", "top"),
        ("Bottom", "nav", "bottom"),
        ("Perspective / Orthographic", "nav", "persp"),
        ("Roll Left", "nav", "roll-left"),
        ("Roll Right", "nav", "roll-right"),
        ("Opposite Side", "nav", "opposite"),
        ("Frame Selected", "nav", "selected"),
        ("Align Camera to View", "nav", "camera-to-view"),
        ("", "", ""),
        ("Move", "tool", "move"),
        ("Rotate", "tool", "rotate"),
        ("Scale", "tool", "scale"),
        ("Orbit", "tool", "orbit"),
        ("Pan", "tool", "pan"),
        ("Zoom", "tool", "zoom"),
        ("Light", "tool", "light"),
        ("", "", ""),
        ("Fly Navigation", "fly", ""),
        ("", "", ""),
        ("Scene Axes", "axes", "scene"),
        ("Object Axes", "axes", "object"),
        ("Frame", "frame", ""),
        ("", "", ""),
        ("One View", "views", "1"),
        ("Two Views", "views", "2"),
        ("Four Views", "views", "4"),
        ("", "", ""),
        ("Fast Preview", "tier", "fast"),
        ("Rendered Preview", "tier", "live"),
        ("Quality Preview", "tier", "refine"),
    ]
    .iter()
    .map(|(label, group, value)| {
        if label.is_empty() {
            Item::command("", "", "")
        } else {
            // Each shows the key the shipped keymap gives it, if any.
            Item::registered(&keymap, label, "studio.view", json!([group, value]))
        }
    })
    .collect()
}
/// Direct layer creation actions in Layer ▸ New.
pub fn new_layers() -> Vec<Item> {
    vec![Item::command("Camera", "newCamera", "cmd+alt+shift+c")]
}
/// Items of Layer ▸ Add 3D Layer. Empty labels are separators.
pub fn new3d() -> Vec<Item> {
    let item = |label: &str, kind: &str| {
        if label.is_empty() {
            Item::command("", "", "")
        } else {
            Item {
                args: vec![json!(kind)],
                ..Item::command(label, "new3d", "")
            }
        }
    };
    [
        ("Cube", "box"),
        ("Sphere", "sphere"),
        ("Plane", "plane"),
        ("Cylinder", "cylinder"),
        ("Cone", "cone"),
        ("Torus", "torus"),
        ("Capsule", "capsule"),
        ("Icosphere", "icosahedron"),
        ("", ""),
        ("Import 3D Model…", "import"),
        ("", ""),
        ("Softbox", "area"),
        ("Spotlight", "spot"),
        ("Bulb", "point"),
        ("Sun", "sun"),
        ("Camera", "camera"),
        ("3D Null", "null"),
        ("", ""),
        // Light presets, placed for the selected model and the shot (the
        // same `light_preset` operation agents use).
        ("Rim Strip Left", "preset:rim_left"),
        ("Rim Strip Right", "preset:rim_right"),
        ("Top Softbox", "preset:top"),
        ("Edge Highlight Card", "preset:edge_card"),
        ("Strip Light", "preset:strip"),
        ("", ""),
        ("Sky", "sky"),
        ("Fog Volume", "fog"),
        ("Terrain", "terrain"),
        ("", ""),
        ("Pine Trees", "scatter:conifer"),
        ("Oak Trees", "scatter:broadleaf"),
        ("Birch Trees", "scatter:birch"),
        ("Bushes", "scatter:bush"),
        ("Grass", "scatter:grass"),
        ("Rocks", "scatter:rock"),
    ]
    .iter()
    .map(|(l, k)| item(l, k))
    .collect()
}
/// The key the menu bar shows for `command` (the person's own once they
/// record one), for a context menu's row of the same command to show it
/// too. `None` when the menu bar has no row for it or the row has no key.
pub fn chord_for(command: &str) -> Option<String> {
    menus()
        .into_iter()
        .flat_map(|(_, items)| items)
        .find(|i| i.command == command && i.args.is_empty() && !i.chord.is_empty())
        .map(|i| i.chord)
}
/// The app's name in its menu (Powermove, or Powermove Preview) and whether
/// it takes updates; the app sets it once, before the menu bar is built.
static APP: std::sync::OnceLock<(&'static str, bool)> = std::sync::OnceLock::new();
pub fn set_app(name: &'static str, updates: bool) {
    let _ = APP.set((name, updates));
}
/// The app's name (Powermove, or Powermove Preview).
pub fn app_name() -> &'static str {
    APP.get().map_or("Powermove", |(name, _)| name)
}
pub fn menus() -> Vec<(&'static str, Vec<Item>)> {
    let (app, updates) = APP.get().copied().unwrap_or(("Powermove", true));
    let eq = equivalents();
    // The menu bar matches these keys itself: the person's key, once they
    // record one (or none, once they remove it), else the item's own.
    let m = |command: &str| {
        let e = eq.iter().find(|e| e.command == command).unwrap();
        let mine = crate::keymap::user_keys(command)
            .filter(|_| !is_fixed(command))
            .map(|keys| keys.first().cloned().unwrap_or_default());
        Item::command(
            &e.label,
            &e.command,
            mine.as_deref().unwrap_or(&e.accelerator),
        )
    };
    let sep = || Item::command("", "", "");
    // Registry-only commands, labelled for the menu bar, with their W1 chords.
    let keymap = crate::keymap::current();
    let r = |label: &str, command: &str| Item::registered(&keymap, label, command, json!([]));
    let r_args = |label: &str, command: &str, args| Item::registered(&keymap, label, command, args);
    let k = Item::command;
    vec![
        (
            app,
            [
                Item::role(&format!("About {app}"), "orderFrontStandardAboutPanel:", ""),
                Item::command("Check for Updates…", "checkForUpdates", ""),
                Item::command("What’s New…", "whatsNew", ""),
            ]
            .into_iter()
            .filter(|i| updates || i.command != "checkForUpdates")
            .chain([
                sep(),
                m("settings"),
                sep(),
                Item::role("Services", "services", ""),
                sep(),
                Item::role(&format!("Hide {app}"), "hide:", "Command+H"),
                Item::role("Hide Others", "hideOtherApplications:", "Command+Alt+H"),
                Item::role("Show All", "unhideAllApplications:", ""),
                sep(),
                // Not `terminate:`: AppKit drops that while any window shows
                // a sheet, so Quit did nothing with the Export sheet (or any
                // question) up (PM-464). The app's quit delegate answers this
                // action at the end of the responder chain and hands it to the
                // quit coordinator, which says what holds the quit.
                Item::role(&format!("Quit {app}"), QUIT_ACTION, "Command+Q"),
            ])
            .collect(),
        ),
        (
            "File",
            vec![
                m("newProject"),
                m("newStoryboard"),
                m("newWindow"),
                Item::command("New", "newFile", ""),
                m("open"),
                Item::command("Open Recent", "openRecent", ""),
                r("Projects…", "projects"),
                sep(),
                // ⌘W closes the tab (Tabs) or the project (Separate Windows),
                // named by the mode the menu bar was built in. Either way it
                // is closeTab with its own key: a page showing closes first,
                // and on Home the window closes.
                if crate::tabs_mode() {
                    m("closeTab")
                } else {
                    Item { label: "Close Project".into(), ..m("closeTab") }
                },
                sep(),
                m("save"),
                m("saveAs"),
                r("Save Take", "native.saveTake"),
                sep(),
                m("import"),
                Item::command("Import Image Sequence…", "importSequence", ""),
                Item::command("Import Folder…", "importFolder", ""),
                Item::command("Import Captions…", "importCaptions", ""),
                sep(),
                m("export"),
                Item::command("Export Captions…", "exportCaptions", ""),
                sep(),
                r("Project Settings…", "projectSettings"),
                sep(),
                m("closeWindow"),
            ],
        ),
        (
            "Edit",
            vec![
                m("contextUndo"),
                m("contextRedo"),
                sep(),
                m("contextCut"),
                m("contextCopy"),
                m("contextPaste"),
                k("Delete", "delete", ""),
                // Its key (Shift-Delete) is shown in the Layer menu: here
                // AppKit would take it from a text field.
                k("Ripple Delete", "rippleDelete", ""),
                k("Lift Work Area", "liftWorkArea", ""),
                k("Extract Work Area", "extractWorkArea", ""),
                sep(),
                k("Keyboard Shortcuts…", "keyboardShortcuts", ""),
                m("contextSelectAll"),
                r("Deselect All", "deselect"),
                sep(),
                m("duplicate"),
                m("split"),
                sep(),
                m("bringForward"),
                m("sendBackward"),
                m("bringToFront"),
                m("sendToBack"),
                sep(),
                Item::role("Spelling and Grammar…", "showGuessPanel:", ""),
                Item::role(
                    "Check Spelling While Typing",
                    "toggleContinuousSpellChecking:",
                    "",
                ),
                Item::role("Writing Tools…", "showWritingTools:", ""),
                Item::role(
                    "Emoji & Symbols",
                    "orderFrontCharacterPalette:",
                    "Control+Command+Space",
                ),
            ],
        ),
        (
            "Composition",
            vec![
                m("newComposition"),
                m("compositionSettings"),
                sep(),
                k("Add Caption at Playhead", "addCaption", ""),
                k("Generate Captions", "generateCaptions", ""),
                sep(),
                m("precompose"),
                k("Release Pre-comp", "releasePrecomp", ""),
                k("Continuously Rasterize", "toggleContinuousRaster", ""),
                sep(),
                k("Split Text by Word", "splitTextWords", ""),
                k("Split Text by Character", "splitTextCharacters", ""),
                k("Split Text by Line", "splitTextLines", ""),
                sep(),
                // Layer commands the shipped keymap has no chord for stand
                // here: the Layer menu lists registry bindings only.
                k("Hide/Show Selected Layers", "toggleVisibility", ""),
                k("Solo Selected Layers", "toggleSolo", ""),
                k("Shy Selected Layers", "toggleShy", ""),
                k("Fit Duration to Composition", "fitToComposition", ""),
                k("Separate Audio", "separateAudio", ""),
                sep(),
                k("Edit Keyframe Value…", "keyframeValue", ""),
                k("Keyframe Velocity…", "keyframeVelocity", ""),
                k("Scale Keyframes…", "scaleKeyframes", ""),
                k("Simplify Keyframes", "simplifyKeyframes", ""),
            ],
        ),
        (
            "Layer",
            vec![
                r("New Solid", "newSolid"),
                Item::command("New", "newLayers", ""),
                r("New Shape", "newShape"),
                r("New Adjustment Layer", "newAdjustment"),
                Item::command("Add 3D Layer", "new3d", ""),
                r("New Null Object", "newNull"),
                sep(),
                r("Group", "groupLayers"),
                r("Ungroup", "ungroupLayers"),
                sep(),
                r("Lock Selected Layers", "lockSelectedLayers"),
                r("Unlock All Layers", "unlockAllLayers"),
                sep(),
                r("Select Previous Layer", "selectPreviousLayer"),
                r("Select Next Layer", "selectNextLayer"),
                r(
                    "Extend Selection to Previous Layer",
                    "extendSelectionPreviousLayer",
                ),
                r("Extend Selection to Next Layer", "extendSelectionNextLayer"),
                sep(),
                r("Trim In Point to Playhead", "trimIn"),
                r("Trim Out Point to Playhead", "trimOut"),
                r("Move In Point to Playhead", "moveLayerIn"),
                r("Move Out Point to Playhead", "moveLayerOut"),
                r("Move to Composition Start", "moveLayerInToStart"),
                r("Move to Composition End", "moveLayerOutToEnd"),
                r("Ripple Trim In Point to Playhead", "rippleTrimIn"),
                r("Ripple Trim Out Point to Playhead", "rippleTrimOut"),
                r("Extend Edit to Playhead", "extendEdit"),
                r_args("Slip One Frame Left", "slipLayers", json!([-1])),
                r_args("Slip One Frame Right", "slipLayers", json!([1])),
                r_args("Slide One Frame Left", "slideLayer", json!([-1])),
                r_args("Slide One Frame Right", "slideLayer", json!([1])),
                r_args("Move One Frame Earlier", "nudgeLayerTime", json!([-1])),
                r_args("Move One Frame Later", "nudgeLayerTime", json!([1])),
                r_args("Move Ten Frames Earlier", "nudgeLayerTime", json!([-10])),
                r_args("Move Ten Frames Later", "nudgeLayerTime", json!([10])),
                sep(),
                r("Speed/Duration…", "speedDuration"),
                r("Enable Time Remapping", "timeRemapLayers"),
                r("Time-Reverse Layer", "reverseLayers"),
                r("Freeze Frame", "freezeFrame"),
                sep(),
                r("Add Default Transition", "addDefaultTransition"),
                sep(),
                r_args("Fit to Frame", "frameLayers", json!(["fit"])),
                r_args("Fill Frame", "frameLayers", json!(["fill"])),
                r_args("Centre in Frame", "frameLayers", json!(["centre"])),
                r("Center Anchor Point", "centerAnchor"),
                r("Edit Text", "text.editSelected"),
                r("Delete", "delete"),
                r("Ripple Delete", "rippleDelete"),
            ],
        ),
        (
            "Timeline",
            vec![
                Item::command("Tools", "timelineTools", ""),
                r("Add Default Transition", "addDefaultTransition"),
                r("Move Clip Up a Track", "timeline.moveTrackUp"),
                r("Move Clip Down a Track", "timeline.moveTrackDown"),
                sep(),
                r("Play/Pause", "play"),
                r("Shuttle Reverse", "shuttleBackward"),
                r("Shuttle Stop", "shuttleStop"),
                r("Shuttle Forward", "shuttleForward"),
                sep(),
                r("Go to Start", "gotoStart"),
                r("Go to End", "gotoEnd"),
                r("Previous Frame", "prevFrame"),
                r("Next Frame", "nextFrame"),
                r_args("Back 10 Frames", "stepFrames", json!([-10])),
                r_args("Forward 10 Frames", "stepFrames", json!([10])),
                r("Previous Keyframe", "timeline.adjacentKeyframe:prev"),
                r("Next Keyframe", "timeline.adjacentKeyframe:next"),
                r("Previous Visible Event", "prevVisibleEvent"),
                r("Next Visible Event", "nextVisibleEvent"),
                sep(),
                r("Go to Layer In Point", "gotoLayerIn"),
                r("Go to Layer Out Point", "gotoLayerOut"),
                r("Go to Work Area Start", "gotoWorkIn"),
                r("Go to Work Area End", "gotoWorkOut"),
                r("Set Work Area Start", "workIn"),
                r("Set Work Area End", "workOut"),
                sep(),
                r_args("Nudge Keyframes Earlier", "nudgeKeyframes", json!([-1])),
                r_args("Nudge Keyframes Later", "nudgeKeyframes", json!([1])),
                r("Add Marker", "timeline.addMarker"),
                sep(),
                r("Zoom In Timeline", "timeline.zoomIn"),
                r("Zoom Out Timeline", "timeline.zoomOut"),
                r("Fit Timeline", "timeline.fit"),
                sep(),
                r("Add Keyframe", "timeline.addKeyframe"),
                r("Add or Remove Position Keyframe", "timeline.keyProperty:p"),
                r("Add or Remove Scale Keyframe", "timeline.keyProperty:s"),
                r("Add or Remove Rotation Keyframe", "timeline.keyProperty:r"),
                r("Add or Remove Opacity Keyframe", "timeline.keyProperty:t"),
                r(
                    "Add or Remove Anchor Point Keyframe",
                    "timeline.keyProperty:a",
                ),
                r("Toggle Hold Keyframe", "timeline.toggleHold"),
                r("Easy Ease", "easyEase"),
                r("Easy Ease In", "easyEaseIn"),
                r("Easy Ease Out", "easyEaseOut"),
                sep(),
                r("Graph Editor", "graph"),
                r("Reveal All Animated Properties", "timeline.revealAll"),
            ],
        ),
        (
            "Playback",
            vec![
                k("Loop Playback", "toggleLoop", ""),
                k("Reset Work Area", "resetWorkArea", ""),
                sep(),
                k("Previous Edge", "prevEdge", ""),
                k("Next Edge", "nextEdge", ""),
                k("Previous Selected Event", "prevSelectedEvent", ""),
                k("Next Selected Event", "nextSelectedEvent", ""),
            ],
        ),
        (
            "View",
            vec![
                m("zoomIn"),
                m("zoomOut"),
                m("actualSize"),
                k("Zoom to 200%", "viewer.zoom200", ""),
                m("fitComposition"),
                k("Fit Composition and Timeline", "fitView", ""),
                m("toggleLayerControls"),
                Item::command("Composition Flowchart", "composition.flowchart", ""),
                sep(),
                k("Timeline in Tracks", "timeline.toggleMode", ""),
                k("Timeline Selection Tool", "timeline.tool:selection", ""),
                k("Ripple Edit Tool", "timeline.tool:ripple", ""),
                k("Roll", "timeline.tool:roll", ""),
                k("Slip Tool", "timeline.tool:slip", ""),
                k("Slide Tool", "timeline.tool:slide", ""),
                k("Timeline Snapping", "timeline.toggleSnapping", ""),
                k("Link Clips", "timeline.toggleLink", ""),
                k("Insert Clip", "timeline.insertClip", ""),
                k("Overwrite Clip", "timeline.overwriteClip", ""),
                k("Append to Storyline", "timeline.appendClip", ""),
                k("Hide Shy Layers", "timeline.toggleShy", ""),
                k("Value Graph", "graph.value", ""),
                k("Speed Graph", "graph.speed", ""),
                k("Merge Selected Curves", "graph.merge", ""),
                k("Fit Selected Curves", "graph.fit", ""),
                sep(),
                Item::command("Tools", "tools", ""),
                r_args("2D / 3D", "studio.view", json!(["look", "toggle"])),
                Item::command("3D", "view3d", ""),
                sep(),
                // Suppresses every extension look, under any look (§5).
                Item::command("Reset Look to Powermove", "look.reset", ""),
                sep(),
                Item::command("Show/Hide Sidebar", "toggleSidebar", ""),
                Item::command("Show/Hide Inspector", "toggleInspector", ""),
                sep(),
                r("Command Palette…", "palette"),
                Item::command("Field Menu…", "fieldMenu", ""),
                r("Agent", "agent"),
                sep(),
                Item::role(
                    "Enter Full Screen",
                    "toggleFullScreen:",
                    "Control+Command+F",
                ),
            ],
        ),
        (
            "Window",
            vec![
                Item::role("Minimize", "performMiniaturize:", "Command+M"),
                Item::role("Zoom", "performZoom:", ""),
                sep(),
                Item::command("Panels", "panels", ""),
                Item::command("Workspace", "workspaces", ""),
                Item::command("Panel Library", "panelLibrary", ""),
                Item::command("Maximize Panel", "maximizePanel", "`"),
                Item::command("Restore Panel", "restorePanel", ""),
                sep(),
                // v1's tab items (Settings › General › Open Projects In:
                // with Separate Windows a new tab is a new window).
                Item::command("New Tab", "newTab", ""),
                m("nextTab"),
                m("previousTab"),
                Item::command("Move Tab to New Window", "moveTabToNewWindow", ""),
                // The app's own: AppKit's merges nothing for windows that
                // never tab on their own (`editor_window_tabbing`).
                Item::command("Merge All Windows", "mergeAllWindows", ""),
                Item::role("Show All Tabs", "toggleTabOverview:", ""),
                sep(),
                Item::command("Store", "store", ""),
                Item::command("Background Tasks", "backgroundTasks", "cmd+9"),
                Item::command("Error Log", "errorLog", ""),
                Item::command("Migration Report", "migrationReport", ""),
                sep(),
                Item::role("Bring All to Front", "arrangeInFront:", ""),
            ],
        ),
        (
            "Help",
            vec![
                Item::command("Powermove Help", "help", ""),
                Item::command("Contact Support…", "contactSupport", ""),
                Item::command("Replay Intro", "welcomeIntro", ""),
            ],
        ),
    ]
}
/// Commands with no row in these menus (the viewer's part of the View menu
/// is built beside them; align and distribute are buttons in Properties):
/// the palette lists them under the menu named, with their keys.
pub fn extras() -> Vec<(&'static str, Item)> {
    let keymap = crate::keymap::current();
    let view =
        |label: &str, command: &str| ("View", Item::registered(&keymap, label, command, json!([])));
    let layer = |label: &str, command: &str, how: &str| {
        (
            "Layer",
            Item::registered(&keymap, label, command, json!([how])),
        )
    };
    let frames = |label: &str, command: &str, count: i32| {
        (
            "Layer",
            Item::registered(&keymap, label, command, json!([count])),
        )
    };
    vec![
        ("Project", Item::registered(&keymap, "Add Composition to Timeline", "native.addCompositionToTimeline", json!([]))),
        ("Project", Item::registered(&keymap, "Add Layer from Asset", "native.addLayerFromAsset", json!([]))),
        view("Show Rulers", "viewer.rulers"),
        view("Show Grid", "viewer.grid"),
        view("Clear Guides", "viewer.clearGuides"),
        view("Lock/Unlock Guides", "viewer.lockGuides"),
        view("Toggle Viewer Snapping", "viewer.snapping"),
        view("Show Safe Areas", "viewer.safeAreas"),
        view("Show Guides", "viewer.guides"),
        view("Show RGB", "viewer.showRGB"),
        view("Show Red Channel", "viewer.showRed"),
        view("Show Green Channel", "viewer.showGreen"),
        view("Show Blue Channel", "viewer.showBlue"),
        view("Show Alpha Channel", "viewer.showAlpha"),
        view("Show Alpha Overlay", "viewer.showAlphaOverlay"),
        view(
            "Show Over-Range and Out-of-Gamut",
            "viewer.showRangeOverlay",
        ),
        view("Popout Viewer", "viewer.popout"),
        view("Toggle Proxies", "viewer.toggleProxies"),
        view("Skimming", "toggleSkimming"),
        view("Audio Skimming", "toggleAudioSkimming"),
        view("Render Selection", "viewer.renderSelection"),
        view("Keep Rendered", "viewer.keepRendered"),
        view("Delete Rendered Frames", "viewer.deleteRendered"),
        view("Apply LUT…", "viewer.applyLut"),
        view("Import CDL…", "color.importCdl"),
        view("Export CDL…", "color.exportCdl"),
        layer("Align Left", "alignLayers", "left"),
        layer("Align Horizontal Centres", "alignLayers", "hcenter"),
        layer("Align Right", "alignLayers", "right"),
        layer("Align Top", "alignLayers", "top"),
        layer("Align Vertical Centres", "alignLayers", "vcenter"),
        layer("Align Bottom", "alignLayers", "bottom"),
        layer("Distribute Horizontally", "distributeLayers", "horizontal"),
        layer("Distribute Vertically", "distributeLayers", "vertical"),
        frames("Slip Ten Frames Left", "slipLayers", -10),
        frames("Slip Ten Frames Right", "slipLayers", 10),
        frames("Slide Ten Frames Left", "slideLayer", -10),
        frames("Slide Ten Frames Right", "slideLayer", 10),
    ]
}
/// The palette's static rows: menu name, command (`palette_command`), label.
/// Every menu command (display-only menus and tools included), rows with
/// arguments, and `extras`.
pub fn palette_rows() -> Vec<(&'static str, String, String)> {
    let mut seen = std::collections::HashSet::new();
    menus()
        .into_iter()
        .flat_map(|(title, items)| items.into_iter().map(move |i| (title, i)))
        .chain(tools().into_iter().map(|i| ("Tools", i)))
        .chain(extras())
        .filter(|(_, i)| {
            !i.command.is_empty() && i.role.is_none() && !SUBMENUS.contains(&i.command.as_str())
        })
        .map(|(title, i)| (title, palette_command(&i.command, &i.args), i.label))
        .filter(|(_, command, _)| seen.insert(command.clone()))
        .collect()
}
/// A palette row's command: its name, with its arguments after a unit
/// separator when it has any (`stepFrames\u{1f}[10]`).
pub fn palette_command(command: &str, args: &[serde_json::Value]) -> String {
    if args.is_empty() {
        command.to_owned()
    } else {
        format!("{command}\u{1f}{}", serde_json::Value::from(args.to_vec()))
    }
}
/// The name and arguments of a palette row's command.
pub fn split_palette_command(command: &str) -> (&str, Vec<serde_json::Value>) {
    match command.split_once('\u{1f}') {
        Some((name, args)) => (name, serde_json::from_str(args).unwrap_or_default()),
        None => (command, vec![]),
    }
}
/// AppKit's keyEquivalent uses the unmodified key and a separate modifier mask.
/// Accepts Electron accelerators (`Command+Shift+H`) and W1 chords (`cmd+shift+h`).
pub fn accelerator(s: &str) -> (String, u64) {
    let mut mods = 0;
    let mut key = String::new();
    // A literal plus is a trailing `+` (`cmd+shift++`).
    let (body, plus) = match s.strip_suffix("++") {
        Some(b) => (b, true),
        None => (s, false),
    };
    for part in body.split('+') {
        match part {
            "CommandOrControl" | "Command" | "cmd" => mods |= 1 << 20,
            "Control" | "ctrl" => mods |= 1 << 18,
            "Alt" | "alt" => mods |= 1 << 19,
            "Shift" | "shift" => mods |= 1 << 17,
            k => key = k.to_lowercase(),
        }
    }
    if plus {
        key = "+".into();
    }
    // NSFunctionKey code points; AppKit draws the matching glyphs.
    let special = match key.as_str() {
        "tab" => Some('\t'),
        "space" => Some(' '),
        "enter" => Some('\r'),
        "backspace" => Some('\u{8}'),
        "delete" => Some('\u{F728}'),
        "escape" => Some('\u{1b}'),
        "up" => Some('\u{F700}'),
        "down" => Some('\u{F701}'),
        "left" => Some('\u{F702}'),
        "right" => Some('\u{F703}'),
        "home" => Some('\u{F729}'),
        "end" => Some('\u{F72B}'),
        "pageup" => Some('\u{F72C}'),
        "pagedown" => Some('\u{F72D}'),
        k if k.len() >= 2 && k.starts_with('f') => k[1..]
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=35).contains(n))
            .and_then(|n| char::from_u32(0xF703 + n)),
        _ => None,
    };
    if let Some(c) = special {
        key = c.to_string();
    }
    (key, mods)
}
/// Human-readable shortcut (`⇧⌘K`) for a W1 chord or Electron accelerator.
pub fn glyphs(chord: &str) -> String {
    if chord.is_empty() {
        return String::new();
    }
    let (key, mods) = accelerator(chord);
    let mut s = String::new();
    for (bit, g) in [(18, "⌃"), (19, "⌥"), (17, "⇧"), (20, "⌘")] {
        if mods & (1 << bit) != 0 {
            s.push_str(g);
        }
    }
    let k = match key.chars().next() {
        Some('\t') => "⇥".into(),
        Some(' ') => "Space".into(),
        Some('\r') => "↩".into(),
        Some('\u{8}') => "⌫".into(),
        Some('\u{F728}') => "⌦".into(),
        Some('\u{1b}') => "⎋".into(),
        Some('\u{F700}') => "↑".into(),
        Some('\u{F701}') => "↓".into(),
        Some('\u{F702}') => "←".into(),
        Some('\u{F703}') => "→".into(),
        Some('\u{F729}') => "↖".into(),
        Some('\u{F72B}') => "↘".into(),
        Some('\u{F72C}') => "⇞".into(),
        Some('\u{F72D}') => "⇟".into(),
        Some(c) if ('\u{F704}'..='\u{F726}').contains(&c) => {
            format!("F{}", c as u32 - 0xF703)
        }
        _ => key.to_uppercase(),
    };
    s.push_str(&k);
    s
}

/// WebKit owns DOM editing, just as AppKit's text editor owns native fields.
pub(crate) fn owns_text_edit(is_text_view: bool, class_name: &str) -> bool {
    is_text_view || class_name.contains("WK") || class_name.contains("Web")
}

#[cfg(test)]
mod edit_responder_tests {
    #[test]
    fn edit_commands_reach_native_fields_and_extension_dom_inputs() {
        for class in ["WKWebView", "WKContentView", "WebHTMLView"] {
            assert!(super::owns_text_edit(false, class), "{class}");
        }
        assert!(super::owns_text_edit(true, "NSTextView"));
        assert!(!super::owns_text_edit(false, "GPUIView"));
        assert!(!super::owns_text_edit(false, "NSButton"));
    }
}

#[cfg(test)]
mod sheet_tests {
    use super::*;
    /// Only app-level commands run while a sheet covers the window: every
    /// one is a real menu command, and nothing that edits, saves, imports,
    /// opens or closes the project under the sheet is among them.
    #[test]
    fn a_sheet_holds_every_command_that_touches_its_window() {
        let commands: Vec<String> = menus()
            .into_iter()
            .flat_map(|(_, items)| items)
            .map(|i| i.command)
            .collect();
        for name in BESIDE_SHEET {
            assert!(commands.iter().any(|c| c == name), "{name}");
        }
        for held in [
            "save",
            "saveAs",
            "import",
            "importFolder",
            "export",
            "duplicate",
            "split",
            "precompose",
            "newComposition",
            "newProject",
            "open",
            "openRecent",
            "closeTab",
            "closeProject",
            "closeWindow",
            "newLayers",
            "panels",
            "workspaces",
            "store",
            "renameProject",
        ] {
            assert!(!runs_beside_sheet(held, true), "{held}");
        }
        // The Edit commands only for a field in the sheet.
        for edit in [
            "contextUndo",
            "contextRedo",
            "contextCut",
            "contextCopy",
            "contextPaste",
            "contextSelectAll",
        ] {
            assert!(runs_beside_sheet(edit, true), "{edit}");
            assert!(!runs_beside_sheet(edit, false), "{edit}");
        }
        assert!(runs_beside_sheet("settings", false));
    }
    #[test]
    fn a_close_command_closes_the_window_in_front_not_the_project_behind_it() {
        // Error Log, the library, Settings, a popped-out viewer: closable
        // windows of their own.
        assert!(closes_in_front(false, false, true));
        // The editor's own window, and the editor behind a sheet, a palette
        // or a field menu, take the command as before.
        assert!(!closes_in_front(true, false, true));
        assert!(!closes_in_front(false, true, true));
        assert!(!closes_in_front(false, true, false));
        // A window with no close button stays.
        assert!(!closes_in_front(false, false, false));
        for close in ["closeTab", "closeWindow", "closeProject"] {
            assert!(CLOSES.contains(&close), "{close}");
        }
        assert!(!CLOSES.contains(&"settings"));
    }
}

#[cfg(test)]
mod every_menu_tests {
    use super::*;
    /// Every menu the app builds, built: the menu bar, each submenu the shell
    /// fills (Tools, 3D, New, Add 3D Layer), the palette's extra rows and
    /// rows, and every key equivalent. A row that names something absent
    /// (a command, an equivalent, a keymap chord) fails here, not at launch.
    #[test]
    fn every_menu_and_submenu_builds() {
        let bar = menus();
        assert!(!bar.is_empty());
        let mut rows = 0;
        for (title, items) in &bar {
            assert!(!title.is_empty());
            for item in items {
                if item.label.is_empty() {
                    continue; // a separator
                }
                rows += 1;
                let label = &item.label;
                assert!(!item.command.is_empty(), "{title} › {label} runs nothing");
                if !item.chord.is_empty() {
                    let (key, _) = accelerator(&item.chord);
                    let chord = &item.chord;
                    assert!(!key.is_empty(), "{title} › {label}: chord {chord}");
                }
            }
        }
        assert!(rows > 50, "{rows} rows");
        for (name, sub) in [
            ("tools", tools()),
            ("view3d", view3d()),
            ("newLayers", new_layers()),
            ("new3d", new3d()),
        ] {
            assert!(!sub.is_empty(), "{name}");
            for item in sub.iter().filter(|i| !i.label.is_empty()) {
                assert!(!item.command.is_empty(), "{name} › {}", item.label);
            }
        }
        assert!(!extras().is_empty());
        assert!(!palette_rows().is_empty());
        for e in equivalents() {
            let (key, _) = accelerator(&e.accelerator);
            assert!(!key.is_empty(), "{} ({})", e.command, e.accelerator);
        }
    }
}

#[cfg(test)]
mod chord_tests {
    /// A context menu's row shows the key the menu bar shows for its
    /// command (Duplicate's ⌘D), and none for a command the bar lacks.
    #[test]
    fn context_rows_show_the_menu_bar_key() {
        let duplicate = super::chord_for("duplicate").expect("Duplicate has a key");
        let (key, flags) = super::accelerator(&duplicate);
        assert_eq!(key, "d");
        assert_ne!(flags, 0);
        assert_eq!(super::chord_for("noSuchCommand"), None);
    }
}

#[cfg(test)]
mod transition_tests {
    #[test]
    fn add_default_transition_shortcut_never_falls_through_to_duplicate() {
        use crate::keyboard::{Effect, Key, Resolver};
        let key = |token, chord: &str| Key {
            token,
            chord: chord.into(),
            field: false,
            repeat: false,
            up: false,
            compat: false,
        };
        let mut resolver = Resolver::new();
        assert!(matches!(
            resolver.submit(key(1, "cmd+alt+d")).as_slice(),
            [Effect::Dispatch { command, .. }] if command == "addDefaultTransition"
        ));
        assert!(resolver.busy(), "later input waits for the command result");
        assert!(
            matches!(resolver.resolve(1, false).as_slice(), [Effect::Consumed(1)]),
            "a refused cut must never run the loose Cmd+D Duplicate binding"
        );
        assert!(matches!(
            resolver.submit(key(2, "cmd+d")).as_slice(),
            [Effect::Dispatch { command, .. }] if command == "duplicate"
        ));
    }

    #[test]
    fn default_transition_shortcuts_are_unique_and_exclude_text_fields() {
        use crate::keyboard::{Effect, Key, Resolver, shipped};

        for chord in ["cmd+alt+d", "shift+d"] {
            let bindings: Vec<_> = shipped().into_iter().filter(|binding| binding.chord == chord).collect();
            assert_eq!(bindings.len(), 1, "{chord}");
            let key = |field, compat| Key {
                token: 1,
                chord: chord.into(),
                field,
                repeat: false,
                up: false,
                compat,
            };

            // Timeline and Viewer use the same native editor resolver.
            assert!(matches!(
                Resolver::new().submit(key(false, false)).as_slice(),
                [Effect::Dispatch { command, .. }] if command == "addDefaultTransition"
            ));
            for (field, compat) in [(true, false), (false, true), (true, true)] {
                assert_eq!(Resolver::new().submit(key(field, compat)), vec![Effect::Replay(1)]);
            }
        }
    }

    #[test]
    fn add_default_transition_has_one_free_key_and_timeline_menu_entry() {
        let bindings = crate::keyboard::shipped();
        let rows: Vec<_> = bindings.iter().filter(|b| b.chord == "cmd+alt+d").collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].command, "addDefaultTransition");
        assert!(!rows[0].in_fields);
        assert!(!rows[0].repeat);
        assert_eq!(
            super::chord_for("addDefaultTransition").as_deref(),
            Some("cmd+alt+d")
        );
        let menus = super::menus();
        let timeline = &menus
            .iter()
            .find(|(title, _)| *title == "Timeline")
            .unwrap()
            .1;
        let item = timeline
            .iter()
            .find(|item| item.command == "addDefaultTransition")
            .unwrap();
        assert_eq!(item.label, "Add Default Transition");
        assert_eq!(item.chord, "cmd+alt+d");
    }
}

#[cfg(test)]
mod storyboard_tests {
    use super::{WithStoryboard::*, *};
    /// Every command the menu bar holds, its submenus' too.
    fn every_row() -> std::collections::BTreeSet<String> {
        menus()
            .into_iter()
            .flat_map(|(_, items)| items)
            .chain(new_file())
            .chain(tools())
            .chain(timeline_tools())
            .chain(new_layers())
            .chain(new3d())
            .chain(view3d())
            .map(|i| i.command)
            .collect()
    }
    /// With a storyboard in front, the board answers its Edit and View rows,
    /// the app's rows run, and everything that acts on the project behind
    /// the board dims and goes nowhere.
    #[test]
    fn a_storyboard_answers_its_edit_rows_and_the_projects_dim() {
        for row in STORYBOARD_ROWS {
            assert_eq!(with_storyboard(row), Board, "{row}");
        }
        for row in [
            "save",
            "saveAs",
            "import",
            "export",
            "projectSettings",
            "newComposition",
            "newSolid",
            "play",
            "split",
            "rippleDelete",
            "toggleSidebar",
            "agent",
            "panels",
            "workspaces",
            "toolSelect",
            "studio.view",
            "timeline.addMarker",
            "toggleLoop",
        ] {
            assert_eq!(with_storyboard(row), Project, "{row}");
        }
        // The app's rows, and commands no row sends (the storyboard's own).
        for row in [
            "settings",
            "newProject",
            "newStoryboard",
            "newWindow",
            "open",
            "projects",
            "closeTab",
            "closeWindow",
            "palette",
            "nextTab",
            "help",
            "storyboard.createProject",
        ] {
            assert_eq!(with_storyboard(row), App, "{row}");
        }
    }
    /// The rows the storyboard lets run, or answers, are rows of the menu
    /// bar: a command renamed there would otherwise dim over a storyboard.
    #[test]
    fn the_rows_a_storyboard_keeps_are_in_the_menu_bar() {
        let rows = every_row();
        for row in STORYBOARD_APP_ROWS.iter().chain(STORYBOARD_ROWS.iter()) {
            assert!(rows.contains(*row), "{row}");
        }
    }
    /// Duplicate names what it copies: the board's elements while a
    /// storyboard is in front, the project's layers otherwise; other rows
    /// keep their titles.
    #[test]
    fn duplicate_says_what_it_copies() {
        assert_eq!(storyboard_title("duplicate", true).as_deref(), Some("Duplicate"));
        assert_eq!(storyboard_title("duplicate", false).as_deref(), Some("Duplicate Layers"));
        assert_eq!(storyboard_title("bringForward", true), None);
        assert_eq!(storyboard_title("contextCopy", true), None);
    }
    #[test]
    fn the_native_view_menu_matches_the_board_zoom_pill_only_on_storyboards() {
        let menus = native_menus();
        let (_, view) = menus.iter().find(|(title, _)| *title == "View").unwrap();
        let board_rows: Vec<_> = view.iter().filter(|row| {
            !row.label.is_empty() && view_context(&row.command) == Some(true)
        }).map(|row| (row.label.as_str(), glyphs(&row.chord))).collect();
        assert_eq!(board_rows, [
            ("Zoom In", "⌘=".into()),
            ("Zoom Out", "⌘-".into()),
            ("Zoom to Fit", "⇧1".into()),
            ("Zoom to Selection", "⇧2".into()),
            ("Zoom to 100%", "⌘0".into()),
        ]);
        assert_eq!(view_context("fitComposition"), Some(false));
        assert_eq!(view_context("actualSize"), Some(false));
        assert_eq!(view_context("look.reset"), None);
        for title in ["Composition", "Layer", "Timeline", "Playback"] {
            assert_eq!(menu_context(title), Some(false));
        }
        assert_eq!(menu_context("Storyboard"), Some(true));
        let (_, board) = menus.iter().find(|(title, _)| *title == "Storyboard").unwrap();
        for row in board.iter().filter(|row| !row.label.is_empty() && row.command != "storyboard.createProject") {
            assert_eq!(with_storyboard(&row.command), Board);
        }
    }
    /// A storyboard keeps the app's keys (Settings, a new document, Quit,
    /// Escape out of a field); the project's keys go on to its canvas.
    #[test]
    fn a_storyboard_keeps_the_apps_keys_and_its_canvas_gets_the_rest() {
        for key in [
            "settings",
            "palette",
            "newProject",
            "newStoryboard",
            "open",
            "projects",
            "blurField",
            "quit",
        ] {
            assert!(storyboard_keeps_key(key), "{key}");
        }
        for key in [
            "undo",
            "redo",
            "copyLayers",
            "cutLayers",
            "contextPaste",
            "selectAll",
            "duplicate",
            "delete",
            "deselect",
            "play",
            "workOut",
            "toolSelect",
            "nudgeSelection",
            "save",
            "zoomIn",
            "bringForward",
            "sendToBack",
            "timeline.revealProperty:t",
        ] {
            assert!(!storyboard_keeps_key(key), "{key}");
        }
        // Every key the app keeps is one the keymap can bind.
        let bound: std::collections::BTreeSet<String> = crate::keyboard::shipped()
            .into_iter()
            .map(|b| b.command)
            .collect();
        for key in ["settings", "palette", "newProject", "newStoryboard", "open", "projects", "blurField"] {
            assert!(bound.contains(key), "{key}");
        }
    }
}
