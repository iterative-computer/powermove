//! AppKit windows and toolbar. No project/document state is authored here.
#[path = "agent_chooser.rs"]
pub mod agent_chooser;
#[path = "coedit_presence.rs"]
mod coedit_presence;
#[path = "flowchart.rs"]
mod flowchart;
#[path = "spotlight.rs"]
mod spotlight;
#[path = "tab_scroll.rs"]
mod tab_scroll;
#[path = "toolbar_source.rs"]
mod toolbar_source;
#[doc(hidden)]
pub use toolbar_source::probe_toolbar_source;
use coedit_presence::CoeditPresence;
pub use flowchart::FlowchartRow;
use tab_scroll::{TabLayout, TabScroll};

use crate::{
    keyboard::{Class, Effect, Key, POINTER, Resolver},
    menu,
    menu_input::{self, Press, Response},
    native_control::{SEGMENT_MENU_INDICATOR, SegmentedControl},
    transient::{
        Choice, ComposerPicker, Picker, PickerRow, composer_picker_frame, composer_picker_interior,
        model_picker_frame, submenu_frame, threads_picker_frame,
    },
};
use foreign_types::ForeignType;
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSArray, NSDate, NSEdgeInsets, NSNumber, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CAGradientLayer, CAMediaTimingFunction, CATransaction, kCAMediaTimingFunctionEaseOut};
use pm_design::{
    Accessibility, ControlMaterial, ControlShape, ControlStyleRegistry, Material,
    ResolvedControlStyle, Scheme, Surface, Tokens, UiComponentKind, UiComponentSpec,
    UiMountMode, is_protected_command,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
};
#[derive(Clone, Debug)]
pub struct Command {
    pub name: String,
    pub args: Vec<serde_json::Value>,
    pub token: Option<u64>,
}
thread_local! {
    static ROUTES:RefCell<HashMap<isize,async_channel::Sender<Command>>>=RefCell::new(HashMap::new());
    static MENU_TARGET:RefCell<Option<Retained<Target>>>=const{RefCell::new(None)};
    static REPLAYING:Cell<bool>=const{Cell::new(false)};
    static DISMISSED_MENU_BUTTONS:Cell<u32>=const{Cell::new(0)};
    /// A press replayed in its turn: the key monitor handles it as a press
    /// but does not queue it again.
    static ORDERED:Cell<bool>=const{Cell::new(false)};
    /// Each editor window's host by window number, for what must reach it
    /// from outside its own event handling (the text being typed, flushed).
    static HOSTS:RefCell<HashMap<isize,std::rc::Weak<RefCell<Host>>>>=RefCell::new(HashMap::new());
    /// Latest shell state per editor window number, read by menus and the palette.
    static MENU_STATES:RefCell<HashMap<isize,MenuState>>=RefCell::new(HashMap::new());
    /// AppKit window number → session window id.
    static WINDOW_IDS:RefCell<HashMap<isize,u64>>=RefCell::new(HashMap::new());
    /// A restored window's place in its group's strip (`WindowState::tab_index`), by window number: a tab that
    /// joins its group after a later one takes its own place (`add_tab`).
    static RESTORE_TAB_INDEX:RefCell<HashMap<isize,usize>>=RefCell::new(HashMap::new());
    /// Each editor window's open pages (Settings, the Store): a tab strip
    /// shows the pages of every window in its group.
    static PAGES:RefCell<HashMap<isize,Vec<(String,String)>>>=RefCell::new(HashMap::new());
    /// Editor windows that show no project (Home alone): never a project tab.
    static HOME_WINDOWS:RefCell<std::collections::HashSet<isize>>=RefCell::new(Default::default());
    /// Menu delegates must outlive their menus (NSMenu.delegate is weak).
    static MENU_DELEGATES:RefCell<Vec<Retained<MenuDelegate>>>=const{RefCell::new(Vec::new())};
    /// The toolbar's segment menus' delegates (a menu holds its delegate
    /// weakly); kept apart from the menu bar's, which a rebuild clears.
    static TOOLBAR_MENU_DELEGATES:RefCell<Vec<Retained<MenuDelegate>>>=const{RefCell::new(Vec::new())};
    /// The context menu being tracked, so a test driver can cancel it.
    static OPEN_MENU:RefCell<Option<Retained<NSMenu>>>=const{RefCell::new(None)};
    /// View ▸ 3D items with their (group, value), for checkmarks.
    static VIEW3D_ITEMS:RefCell<Vec<(String,String,Retained<NSMenuItem>)>>=const{RefCell::new(Vec::new())};
    static CONTEXT_MENUS: RefCell<ContextMenus> = RefCell::new(ContextMenus::default());
}
/// Checkmarks for View ▸ 3D (3d-studio.md §2: the same names and checkmarks
/// as the viewer bar): `on(group, value)` says whether a row is current.
pub fn check_view3d(on: &dyn Fn(&str, &str) -> bool) {
    VIEW3D_ITEMS.with(|items| {
        for (group, value, item) in &*items.borrow() {
            let state = if on(group, value) { 1 } else { 0 };
            if item.state() != state {
                item.setState(state);
            }
        }
    });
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
    /// Window ▸ Workspace: id, name, built-in (built-ins first).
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
    /// A storyboard is in front: every menu dims the project's rows, and
    /// the Edit and View rows the board answers act on it
    /// (`menu::with_storyboard`).
    pub storyboard: bool,
}
/// The editor window commands should go to: the key window, else the main window
/// (a key palette/field-menu child panel is not an editor window), else the
/// frontmost editor (the app is inactive, e.g. a menu item invoked through
/// accessibility while another app is frontmost).
fn editor_window_number() -> Option<isize> {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    ROUTES.with(|r| {
        let r = r.borrow();
        [app.keyWindow(), app.mainWindow()]
            .into_iter()
            .flatten()
            .map(|w| w.windowNumber())
            .find(|n| r.contains_key(n))
            .or_else(|| {
                app.orderedWindows()
                    .to_vec()
                    .into_iter()
                    .map(|w| w.windowNumber())
                    .find(|n| r.contains_key(n))
            })
    })
}
/// The key window when it is a window of its own rather than an editor's
/// (`menu::closes_in_front`).
fn front_window_of_its_own(app: &NSApplication) -> Option<Retained<NSWindow>> {
    app.keyWindow().filter(|w| {
        menu::closes_in_front(
            ROUTES.with(|r| r.borrow().contains_key(&w.windowNumber())),
            w.parentWindow().is_some() || w.sheetParent().is_some(),
            w.styleMask().contains(NSWindowStyleMask::Closable),
        )
    })
}
/// Whether a sheet is up where the menu's commands would act: the key
/// window is a sheet or has one (New Project over Home), the main window
/// has one, or the window commands go to has one.
fn sheet_up() -> bool {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.keyWindow()
        .is_some_and(|k| k.isSheet() || k.attachedSheet().is_some())
        || app
            .mainWindow()
            .is_some_and(|m| m.attachedSheet().is_some())
        || editor_window_number()
            .and_then(|n| app.windowWithWindowNumber(n))
            .is_some_and(|w| w.attachedSheet().is_some())
}
/// Menu-bar menus whose rows dim when their command cannot run now
/// (`MenuState::disabled`); every menu dims for a sheet.
const STATEFUL_MENUS: [&str; 4] = ["Edit", "Composition", "Playback", "View"];
thread_local! {
    static PROJECT_HISTORY: RefCell<[Option<String>; 2]> = const { RefCell::new([None, None]) };
}
/// The Edit menu's Undo (`index` 0) or Redo (1) title.
fn history_item_title(index: usize, field: bool, workspace: bool, project: Option<&str>) -> String {
    let verb = ["Undo", "Redo"][index];
    if field {
        verb.to_owned()
    } else if workspace {
        format!("{verb} Move Panel")
    } else {
        project.map_or_else(|| verb.to_owned(), |label| format!("{verb} {label}"))
    }
}
fn history_title(item: &NSMenuItem, index: usize, field: bool, workspace: bool, interface: bool) {
    let title = if interface && !field {
        format!("{} Interface changes", ["Undo", "Redo"][index])
    } else {
        PROJECT_HISTORY.with(|h| history_item_title(index, field, workspace, h.borrow()[index].as_deref()))
    };
    // Every publication names Undo and Redo again; a title set to itself
    // still makes the menu bar lay out and redraw on the main thread.
    if item.title().to_string() != title {
        item.setTitle(&NSString::from_str(&title));
    }
}
/// The Edit menu's Undo and Redo named by the front project's history
/// ("Undo New Solid"; the plain verb, dimmed, when there is none). Under a
/// sheet the items belong to its field: the names are kept until it closes
/// rather than written over the field's (an export publishes all along).
pub fn history_titles(undo: Option<&str>, redo: Option<&str>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    PROJECT_HISTORY.with(|h| *h.borrow_mut() = [undo.map(str::to_owned), redo.map(str::to_owned)]);
    let app = NSApplication::sharedApplication(mtm);
    let Some(root) = app.mainMenu() else { return };
    let sheet = sheet_up();
    let state = active_state();
    for top in root.itemArray() {
        if top.title().to_string() != "Edit" {
            continue;
        }
        let Some(menu) = top.submenu() else { continue };
        for (index, label) in [undo, redo].into_iter().enumerate() {
            if sheet {
                continue;
            }
            if let Some(item) = menu.itemAtIndex(index as isize) {
                history_title(&item, index, false, state.workspace_history[index], state.interface_history[index]);
                let enabled = label.is_some() || state.workspace_history[index];
                if item.isEnabled() != enabled {
                    item.setEnabled(enabled);
                }
            }
        }
    }
}
#[cfg(test)]
mod history_title_tests {
    use super::history_item_title;
    /// The titles the Edit menu showed before writes were skipped when
    /// unchanged: the same text for the same history.
    #[test]
    fn undo_and_redo_titles_are_unchanged() {
        assert_eq!(
            history_item_title(0, false, false, Some("New Solid")),
            "Undo New Solid"
        );
        assert_eq!(
            history_item_title(1, false, false, Some("Move")),
            "Redo Move"
        );
        assert_eq!(history_item_title(0, false, false, None), "Undo");
        assert_eq!(
            history_item_title(1, false, true, Some("Move")),
            "Redo Move Panel"
        );
        assert_eq!(history_item_title(0, true, true, Some("Move")), "Undo");
    }
}
/// Under a sheet, its field's Undo or Redo only when the field has one to
/// make; an item that cannot act shows dimmed. Other commands are not asked.
fn field_can(name: &str) -> bool {
    let redo = match name {
        "contextUndo" => false,
        "contextRedo" => true,
        _ => return true,
    };
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.keyWindow()
        .and_then(|w| w.firstResponder())
        .is_some_and(|r| {
            // SAFETY: NSResponder's undoManager, and NSUndoManager's
            // canUndo/canRedo, read on the main thread.
            let manager: Option<Retained<AnyObject>> = unsafe { msg_send![&*r, undoManager] };
            manager.is_some_and(|m| unsafe {
                if redo {
                    msg_send![&*m, canRedo]
                } else {
                    msg_send![&*m, canUndo]
                }
            })
        })
}
/// Undo or Redo in the Agent composer with nothing of its own to take back
/// (its prompt was sent and its typing undo cleared): the command goes on to
/// the project's undo, the agent's change set among it (PM-749).
pub fn composer_passes(responder: &NSResponder, name: &str) -> bool {
    let redo = match name {
        "contextUndo" => false,
        "contextRedo" => true,
        _ => return false,
    };
    if !responder
        .class()
        .name()
        .to_string_lossy()
        .contains("PMComposerTextView")
    {
        return false;
    }
    // SAFETY: NSResponder's undoManager, and NSUndoManager's canUndo or
    // canRedo, read on the main thread.
    let manager: Option<Retained<AnyObject>> = unsafe { msg_send![responder, undoManager] };
    !manager.is_some_and(|m| unsafe {
        if redo {
            msg_send![&*m, canRedo]
        } else {
            msg_send![&*m, canUndo]
        }
    })
}
/// Whether a text field in the key window is being edited (a sheet's name
/// field): its own Undo, Cut, Copy and Paste then have something to act on.
fn key_field_editing() -> bool {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.keyWindow()
        .and_then(|w| w.firstResponder())
        .is_some_and(|r| {
            menu::owns_text_edit(
                unsafe { msg_send![&*r, isKindOfClass: NSTextView::class()] },
                &r.class().name().to_string_lossy(),
            )
        })
}
fn active_send(command: Command) {
    // A row picked with a storyboard in front: the board answers its Edit
    // and View rows, and the project's rows behind it go nowhere.
    let command = if active_state().storyboard {
        match menu::with_storyboard(&command.name) {
            menu::WithStoryboard::Board => Command {
                name: menu::STORYBOARD_EDIT.into(),
                args: vec![command.name.into()],
                token: None,
            },
            menu::WithStoryboard::Project => return,
            menu::WithStoryboard::App => command,
        }
    } else {
        command
    };
    if let Some(n) = editor_window_number() {
        ROUTES.with(|r| {
            if let Some(tx) = r.borrow().get(&n) {
                let _ = tx.try_send(command);
            }
        });
    } else {
        // No editor yet (the first run's Welcome window): the Edit commands
        // still reach the field being typed in, as the editor's host sends them.
        field_edit(&command.name);
    }
}
/// Undo, Cut, Copy, Paste and Select All for the key window's field editor,
/// if a field is being edited.
fn field_edit(name: &str) -> bool {
    let selector = match name {
        "contextUndo" => sel!(undo:),
        "contextRedo" => sel!(redo:),
        "contextCut" => sel!(cut:),
        "contextCopy" => sel!(copy:),
        "contextPaste" => sel!(paste:),
        "contextSelectAll" => sel!(selectAll:),
        _ => return false,
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let editing = app
        .keyWindow()
        .and_then(|w| w.firstResponder())
        .is_some_and(|r| unsafe { msg_send![&*r, isKindOfClass: NSTextView::class()] });
    editing && unsafe { app.sendAction_to_from(selector, None, None) }
}
/// A press or its gesture's other events (not a move or a scroll).
fn is_pointer(e: &NSEvent) -> bool {
    matches!(
        e.r#type(),
        NSEventType::LeftMouseDown
            | NSEventType::LeftMouseUp
            | NSEventType::LeftMouseDragged
            | NSEventType::RightMouseDown
            | NSEventType::RightMouseUp
            | NSEventType::RightMouseDragged
    )
}
/// Keep the release and any drag paired with a press the menu consumed.
fn consumes_dismissed_gesture(event: &NSEvent) -> bool {
    if !is_pointer(event) {
        return false;
    }
    DISMISSED_MENU_BUTTONS.with(|buttons| {
        let button = 1 << event.buttonNumber();
        let consumed = buttons.get() & button != 0;
        match event.r#type() {
            NSEventType::LeftMouseDown | NSEventType::RightMouseDown => {
                // The previous release may have happened outside the app.
                buttons.set(buttons.get() & !button);
                false
            }
            NSEventType::LeftMouseUp | NSEventType::RightMouseUp => {
                buttons.set(buttons.get() & !button);
                consumed
            }
            _ => consumed,
        }
    })
}

fn native_menu_trigger(view: &NSView) -> bool {
    if let Some(control) = view.downcast_ref::<NSControl>() {
        control.isEnabled()
            && (control.isKindOfClass(NSPopUpButton::class())
                || control.action() == Some(sel!(projectMenu:)))
    } else {
        false
    }
}

/// Sends an event the key queue held, in its turn. A key goes past the key
/// monitor (it was handled there); a press goes through it, so its pointer
/// handling runs, without being queued again; afterwards the keys queued
/// behind it go where the keyboard now is (a click that opened a text).
fn send_replayed(event: &NSEvent, host: Option<&Rc<RefCell<Host>>>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if is_pointer(event) {
        ORDERED.with(|guard| {
            guard.set(true);
            app.sendEvent(event);
            guard.set(false);
        });
        if let Some(mut h) = host.and_then(|h| h.try_borrow_mut().ok()) {
            if crate::typing::expecting() {
                // The press opens a text a turn from now: what was typed
                // after it waits for that text, in order (typing::hold).
                for key in h.resolver.take_queued() {
                    h.typed.remove(&key.token);
                    if let Some(event) = h.events.remove(&key.token) {
                        crate::typing::hold(event);
                    }
                }
            } else {
                let field = h.text_has_keyboard();
                h.resolver.retarget(field);
            }
        }
    } else {
        REPLAYING.with(|guard| {
            guard.set(true);
            app.sendEvent(event);
            guard.set(false);
        });
    }
}
/// Every key still on its way to the text being edited in the key window
/// reaches it now, in order (`Host::flush_typing`): the canvas text editor
/// asks before it commits, so no key typed before the edit ends is lost.
pub fn flush_typing() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(number) = NSApplication::sharedApplication(mtm)
        .keyWindow()
        .map(|w| w.windowNumber())
    else {
        return;
    };
    if let Some(host) = HOSTS.with(|h| h.borrow().get(&number).and_then(|w| w.upgrade())) {
        Host::flush_typing(&host);
    }
}
/// Sends `name` to the current editor exactly as its menu item would.
/// `name`, or `name/arg/arg…` for a command with string arguments (an
/// item such as View ▸ 2D / 3D, `studio.view/look/toggle`).
pub fn send_menu_command(name: &str) {
    let mut parts = name.split('/');
    active_send(Command {
        name: parts.next().unwrap_or_default().into(),
        args: parts.map(serde_json::Value::from).collect(),
        token: None,
    });
}
/// Frame of the current editor window (key, else main), for cascading new windows.
pub fn editor_frame() -> Option<[f64; 4]> {
    let mtm = MainThreadMarker::new().unwrap();
    let w = NSApplication::sharedApplication(mtm).windowWithWindowNumber(editor_window_number()?)?;
    let f = w.frame();
    Some([f.origin.x, f.origin.y, f.size.width, f.size.height])
}
fn active_state() -> MenuState {
    editor_window_number()
        .and_then(|n| MENU_STATES.with(|m| m.borrow().get(&n).cloned()))
        .unwrap_or_default()
}

#[derive(Default)]
struct ContextMenus {
    storyboard: Option<bool>,
    items: Vec<(Retained<NSMenuItem>, bool)>,
}

fn sync_context_menus() {
    let storyboard = storyboard_in_front();
    CONTEXT_MENUS.with(|menus| {
        let mut menus = menus.borrow_mut();
        if menus.storyboard == Some(storyboard) {
            return;
        }
        menus.storyboard = Some(storyboard);
        for (item, on_storyboard) in &menus.items {
            item.setHidden(*on_storyboard != storyboard);
        }
    });
}

/// A storyboard is in front of the window the menu bar acts on: rows the
/// app adds for the project (the viewer's) dim, as the menu bar's own do.
pub fn storyboard_in_front() -> bool {
    editor_window_number()
        .is_some_and(|n| MENU_STATES.with(|m| m.borrow().get(&n).is_some_and(|s| s.storyboard)))
}
/// Settings › General › Interface › Reduce Interface Motion: this Mac's
/// choice, off until turned on. Views read it through [`settings`], as they
/// do the system's Reduce Motion.
const REDUCE_INTERFACE_MOTION: &str = "PowermoveReduceInterfaceMotion";
fn interface_motion_choice() -> &'static std::sync::atomic::AtomicBool {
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
/// Whether the interface holds still: the person's choice or the system's.
pub fn motion_reduced() -> bool {
    settings().reduce_motion
}
pub fn settings() -> Accessibility {
    let w = NSWorkspace::sharedWorkspace();
    // Review captures may force settings for this process (comma-separated
    // `increase-contrast`, `reduce-transparency`, `reduce-motion`).
    // Development builds only; release builds follow the system alone.
    let forced = if cfg!(debug_assertions) {
        std::env::var("PM_NATIVE_ACCESSIBILITY").unwrap_or_default()
    } else {
        String::new()
    };
    let on = |name: &str| forced.split(',').any(|f| f.trim() == name);
    Accessibility {
        reduce_transparency: on("reduce-transparency")
            || w.accessibilityDisplayShouldReduceTransparency(),
        increase_contrast: on("increase-contrast")
            || w.accessibilityDisplayShouldIncreaseContrast(),
        reduce_motion: on("reduce-motion")
            || reduce_interface_motion()
            || w.accessibilityDisplayShouldReduceMotion(),
    }
}
/// The highest zoom whose layer stays inside Metal's largest drawable.
pub fn zoom_limit(dimensions: [f64; 2], backing: f64) -> f64 {
    8192. / dimensions[0].max(dimensions[1]) / backing
}
pub fn native_color(rgb: u32) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        ((rgb >> 16) & 255) as f64 / 255.,
        ((rgb >> 8) & 255) as f64 / 255.,
        (rgb & 255) as f64 / 255.,
        1.,
    )
}
pub fn appearance(w: &NSWindow, t: &Tokens) {
    if std::env::var_os("PM_NATIVE_APPEARANCE").is_none() {
        w.setAppearance(None);
        return;
    }
    let name = unsafe {
        if t.scheme == Scheme::Light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    w.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}
/// Applies a forced scheme (`PM_NATIVE_APPEARANCE`) app-wide, so context
/// menus match the windows.
pub fn app_appearance(t: &Tokens) {
    let name = unsafe {
        if t.scheme == Scheme::Light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
        .setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}
/// The window ground: clear over a behind-window blur while translucent,
/// the solid `window` colour under Reduce Transparency or in macOS Full Screen
/// (so AppKit's sliding fullscreen menu/toolbar overlay never composites
/// transparently over the panel headers underneath).
fn apply_ground(window: &NSWindow, backdrop: &NSView, t: &Tokens, fullscreen: bool) {
    apply_ground_with_controls(
        window,
        backdrop,
        t,
        fullscreen,
        &ControlStyleRegistry::default(),
    );
}

fn apply_ground_with_controls(
    window: &NSWindow,
    backdrop: &NSView,
    t: &Tokens,
    fullscreen: bool,
    controls: &ControlStyleRegistry,
) {
    let resolved = controls.resolve(t, "card", "panel", "glass.backdrop");
    if resolved.has_override
        && (resolved.material.is_flat_or_solid() || resolved.fill.is_some())
    {
        backdrop.setHidden(true);
        window.setOpaque(true);
        let colour = if resolved.material == ControlMaterial::Transparent {
            native_color(t.colors.window)
        } else {
            native_color(resolved.fill.unwrap_or(t.colors.window))
        };
        window.setBackgroundColor(Some(&colour));
        return;
    }
    let translucent = if resolved.has_override && resolved.material.is_glass() {
        !t.accessibility.reduce_transparency && !fullscreen
    } else {
        t.translucent() && !fullscreen
    };
    backdrop.setHidden(!translucent);
    window.setOpaque(!translucent);
    let colour = if translucent {
        NSColor::clearColor()
    } else {
        native_color(t.colors.window)
    };
    window.setBackgroundColor(Some(&colour));
}
/// In macOS Full Screen, AppKit moves `NSToolbarView` / `NSTitlebarContainerView`
/// into a separate `NSToolbarFullScreenWindow` that slides down with the menu bar
/// when hovering the top edge. With `FullSizeContentView` + `Unified` toolbar on
/// macOS 26, that overlay window stays transparent even when
/// `titlebarAppearsTransparent` is `false`, so panel headers bleed through it.
/// Paint an opaque `window` background directly on the fullscreen overlay window
/// and its titlebar container while fullscreen, and clear it when exiting.
fn style_fullscreen_toolbar(window: &NSWindow, tabs: &NSView, t: &Tokens, fullscreen: bool) {
    window.setTitlebarAppearsTransparent(!fullscreen);
    let sep = if fullscreen {
        objc2_app_kit::NSTitlebarSeparatorStyle::Line
    } else {
        objc2_app_kit::NSTitlebarSeparatorStyle::None
    };
    window.setTitlebarSeparatorStyle(sep);
    let bg = native_color(t.colors.window);
    let cg = bg.CGColor();
    let paint_ancestors = |view: &NSView, solid: bool| {
        let mut cur: Option<Retained<NSView>> = unsafe { view.superview() };
        while let Some(v) = cur {
            let cls = v.class().name().to_string_lossy();
            if cls.contains("NSTitlebarContainerView") || cls.contains("NSTitlebarView") {
                v.setWantsLayer(true);
                if let Some(layer) = v.layer() {
                    layer.setBackgroundColor(solid.then_some(&*cg));
                }
            }
            cur = unsafe { v.superview() };
        }
    };
    if fullscreen {
        if let Some(tb_win) = tabs.window()
            && !std::ptr::eq(Retained::as_ptr(&tb_win), window as *const NSWindow)
        {
            tb_win.setOpaque(true);
            tb_win.setBackgroundColor(Some(&bg));
            if let Some(content) = tb_win.contentView() {
                content.setWantsLayer(true);
                if let Some(layer) = content.layer() {
                    layer.setBackgroundColor(Some(&cg));
                }
            }
        }
        if let Some(children) = window.childWindows() {
            for child in children.to_vec() {
                let cls = child.class().name().to_string_lossy();
                if cls.contains("ToolbarFullScreen") {
                    child.setOpaque(true);
                    child.setBackgroundColor(Some(&bg));
                    if let Some(content) = child.contentView() {
                        content.setWantsLayer(true);
                        if let Some(layer) = content.layer() {
                            layer.setBackgroundColor(Some(&cg));
                        }
                    }
                }
            }
        }
        paint_ancestors(tabs, true);
    } else {
        paint_ancestors(tabs, false);
    }
}
fn ground(window: &NSWindow, backdrop: &NSView, t: &Tokens) {
    ground_with_controls(window, backdrop, t, &ControlStyleRegistry::default());
}
fn ground_with_controls(
    window: &NSWindow,
    backdrop: &NSView,
    t: &Tokens,
    controls: &ControlStyleRegistry,
) {
    let fullscreen = window.styleMask().contains(NSWindowStyleMask::FullScreen);
    apply_ground_with_controls(window, backdrop, t, fullscreen, controls);
}
/// Behind-window blur under everything in the content view; GPUI tints it
/// with `Tokens::ground`.
fn backdrop(mtm: MainThreadMarker, content: &NSView) -> Retained<NSVisualEffectView> {
    let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), content.bounds());
    v.setMaterial(NSVisualEffectMaterial::UnderWindowBackground);
    v.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    v.setState(NSVisualEffectState::Active);
    v.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    content.addSubview_positioned_relativeTo(&v, NSWindowOrderingMode::Below, None);
    v
}
pub fn rect(r: crate::layout::Rect, h: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(r.x as f64, h - r.y as f64 - r.h as f64),
        NSSize::new(r.w as f64, r.h as f64),
    )
}
fn surface_glass_meta(surface: Surface) -> (&'static str, &'static str, &'static str) {
    match surface {
        Surface::Palette => ("popover", "palette", "glass.palette"),
        Surface::Menu => ("menu", "menu", "glass.menu"),
        Surface::Popover => ("popover", "popover", "glass.popover"),
        Surface::FloatingBar => ("card", "floating", "glass.floating"),
        Surface::Toolbar => ("card", "toolbar", "glass.toolbar"),
        Surface::Sidebar => ("card", "sidebar", "glass.sidebar"),
        Surface::Timeline => ("card", "timeline", "glass.timelineStrip"),
        _ => ("card", "floating", "glass.floating"),
    }
}

pub fn material(
    mtm: MainThreadMarker,
    frame: NSRect,
    t: &Tokens,
    surface: Surface,
) -> Retained<NSView> {
    material_with_controls(mtm, frame, t, surface, &ControlStyleRegistry::default(), "")
}

pub fn material_with_controls(
    mtm: MainThreadMarker,
    frame: NSRect,
    t: &Tokens,
    surface: Surface,
    controls: &ControlStyleRegistry,
    id: &str,
) -> Retained<NSView> {
    let (class, surface_name, fallback_id) = surface_glass_meta(surface);
    let effective_id = if id.is_empty() { fallback_id } else { id };
    let resolved = controls.resolve(t, class, surface_name, effective_id);
    let glass_avail = objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some();
    let kind = if t.accessibility.reduce_transparency {
        Material::Solid
    } else if resolved.hidden {
        Material::Solid
    } else if resolved.has_override && (resolved.material.is_flat_or_solid() || resolved.fill.is_some())
    {
        Material::Solid
    } else if resolved.has_override && resolved.material.is_glass() {
        if glass_avail {
            Material::Glass
        } else {
            Material::VisualEffect
        }
    } else if resolved.wants_flat_native_replacement() {
        Material::Solid
    } else {
        t.material(surface, glass_avail)
    };
    match kind {
        Material::Solid => {
            let v = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
            v.setBoxType(NSBoxType::Custom);
            if resolved.hidden {
                v.setFillColor(&NSColor::clearColor());
                v.setBorderWidth(0.0);
                v.setHidden(true);
                return Retained::into_super(v);
            }
            let fill_rgb = if resolved.has_override {
                resolved.fill.unwrap_or(t.colors.floating)
            } else {
                t.colors.floating
            };
            let fill_color = if resolved.has_override
                && resolved.material == ControlMaterial::Transparent
            {
                NSColor::clearColor()
            } else if resolved.has_override {
                native_color(fill_rgb).colorWithAlphaComponent(f64::from(resolved.opacity))
            } else {
                native_color(fill_rgb)
            };
            v.setFillColor(&fill_color);
            let border_rgb = if resolved.has_override {
                resolved.border_color.unwrap_or(t.colors.separator)
            } else {
                t.colors.separator
            };
            let border_width = if resolved.has_override {
                f64::from(resolved.border_width)
            } else {
                f64::from(t.metrics.border)
            };
            let radius = if resolved.has_override {
                f64::from(resolved.radius)
            } else {
                f64::from(t.metrics.panel_radius)
            };
            v.setBorderColor(&native_color(border_rgb));
            v.setBorderWidth(border_width);
            v.setCornerRadius(radius);
            Retained::into_super(v)
        }
        Material::Glass => {
            let v = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), frame);
            let radius = if resolved.has_override {
                f64::from(resolved.radius)
            } else {
                f64::from(t.metrics.panel_radius)
            };
            v.setCornerRadius(radius);
            if resolved.has_override {
                if let Some(tint_rgb) = resolved.glass_tint {
                    let alpha = f64::from(resolved.glass_opacity.unwrap_or(0.35));
                    v.setTintColor(Some(&native_color(tint_rgb).colorWithAlphaComponent(alpha)));
                }
                if resolved.material == ControlMaterial::TintedGlass {
                    v.setStyle(NSGlassEffectViewStyle::Regular);
                } else if resolved.material == ControlMaterial::LiquidGlass {
                    v.setStyle(NSGlassEffectViewStyle::Clear);
                }
            }
            let body =
                NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, frame.size));
            v.setContentView(Some(&body));
            Retained::into_super(v)
        }
        Material::VisualEffect => {
            let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
            v.setMaterial(NSVisualEffectMaterial::Popover);
            v.setState(NSVisualEffectState::Active);
            Retained::into_super(v)
        }
    }
}
/// A transparent GPUI window over the shell's behind-window blur, tinted by
/// its own content (the Project Library sidebar), as the editor's ground.
/// Solid `window` under Reduce Transparency. GPUI's own `Blurred` background
/// panics in its layer update, so windows use this instead.
pub fn window_backdrop(w: &gpui::Window, t: &Tokens) {
    let mtm = MainThreadMarker::new().unwrap();
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(w).unwrap().as_raw()
    else {
        return;
    };
    let gpui: Retained<NSView> =
        unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
    let (Some(window), Some(content)) =
        (gpui.window(), gpui.window().and_then(|w| w.contentView()))
    else {
        return;
    };
    let view = backdrop(mtm, &content);
    ground(&window, &view, t);
}
/// A sidebar's ground, `width` wide and `height` tall at the content view's
/// leading edge: the chrome's one tone (`Tokens::ground`), the window tint
/// over the same behind-window blur as the ground around the content sheet,
/// solid `window` under Reduce Transparency. The sidebar is never a tone of
/// its own (owner, 2026-11-26): a tinted clear glass here drew a cooler,
/// darker grey than the ground beside it in light and a third chrome tone.
/// Its frame is `sidebar_rect`, which runs past the window's edges and under
/// the sheet's leading corners.
fn sidebar_material(
    mtm: MainThreadMarker,
    t: &Tokens,
    width: f32,
    height: f64,
    controls: &ControlStyleRegistry,
) -> Retained<NSView> {
    let [x, y, w, h] = sidebar_rect(width, height);
    let view = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)),
    );
    view.setWantsLayer(true);
    let resolved = controls.resolve(t, "card", "sidebar", "glass.sidebar");
    let (ground, alpha) = if resolved.has_override
        && (resolved.material.is_flat_or_solid() || resolved.fill.is_some())
    {
        let rgb = resolved.fill.unwrap_or(t.colors.window);
        let alpha = if resolved.material == ControlMaterial::Transparent {
            0.0
        } else {
            resolved.opacity
        };
        (rgb, alpha)
    } else if resolved.has_override && resolved.glass_tint.is_some() {
        (
            resolved.glass_tint.unwrap_or(t.colors.window),
            resolved.glass_opacity.unwrap_or(t.ground().1),
        )
    } else {
        t.ground()
    };
    if let Some(layer) = view.layer() {
        layer.setBackgroundColor(Some(
            &native_color(ground)
                .colorWithAlphaComponent(alpha as f64)
                .CGColor(),
        ));
    }
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
    view
}
/// The sidebar ground's frame in a content view `height` tall (AppKit's
/// bottom-up points: x, y, width, height): exactly the leading column the
/// GPUI view leaves unpainted, so the chrome tint is laid once everywhere.
fn sidebar_rect(width: f32, height: f64) -> [f64; 4] {
    [0., 0., f64::from(width), height]
}
/// Gives a sheet a new content height. The first time, its top edge is put
/// where a sheet `tallest` high stands centred in its parent (the most it
/// will grow to, so it never runs off its parent); from then on the top stays
/// there, so a sheet whose content changes height grows and shrinks downwards
/// and is never centred again on the way (AppKit centres a sheet on every
/// new frame; the window class hangs it from the pinned top instead). The
/// frame is set on a later turn of the run loop, because a view asks for
/// this while its window is being drawn and resizing calls back into it.
pub fn resize_from_top(w: &gpui::Window, height: f32, tallest: f32, cx: &mut gpui::App) {
    // A window with no AppKit view (a headless test's) has no frame to set.
    let Ok(handle) = HasWindowHandle::window_handle(w) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let view: Retained<NSView> =
        unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
    let Some(window) = view.window() else {
        return;
    };
    cx.spawn(async move |_| {
        let frame = window.frame();
        let grow = f64::from(height) - window.contentRectForFrameRect(frame).size.height;
        if grow.abs() < 0.25 {
            return;
        }
        let tall = frame.size.height + grow;
        if window.respondsToSelector(sel!(pmPinSheetTop:)) {
            let most = tall.max(tall + f64::from(tallest - height));
            let _: () = unsafe { msg_send![&*window, pmPinSheetTop: most] };
        }
        window.setFrame_display(
            NSRect::new(
                NSPoint::new(frame.origin.x, frame.origin.y - grow),
                NSSize::new(frame.size.width, tall),
            ),
            true,
        );
    })
    .detach();
}
/// Frames a borderless GPUI window as a popover: `Surface::Popover` material
/// (glass on macOS 26, a visual-effect popover before, solid `floating`
/// under Reduce Transparency) under the transparent GPUI view, rounded to
/// `popover_radius`, with the system shadow. The GPUI content stays clear.
pub fn popover_frame(w: &gpui::Window, t: &Tokens) {
    popover_frame_with_controls(w, t, &ControlStyleRegistry::default());
}

pub fn popover_frame_with_controls(
    w: &gpui::Window,
    t: &Tokens,
    controls: &ControlStyleRegistry,
) {
    let mtm = MainThreadMarker::new().unwrap();
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(w).unwrap().as_raw()
    else {
        return;
    };
    let gpui: Retained<NSView> =
        unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
    let Some(window) = gpui.window() else {
        return;
    };
    let Some(content) = window.contentView() else {
        return;
    };
    appearance(&window, t);
    let resolved = controls.resolve(t, "popover", "popover", "glass.popover");
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(!(resolved.has_override && resolved.shadow == Some(false)));
    let radius = if resolved.has_override {
        f64::from(resolved.radius)
    } else {
        t.metrics.popover_radius as f64
    };
    let mat = material_with_controls(
        mtm,
        content.bounds(),
        t,
        Surface::Popover,
        controls,
        "glass.popover",
    );
    mat.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    if let Ok(glass) = mat.clone().downcast::<NSGlassEffectView>() {
        glass.setCornerRadius(radius);
    } else if let Ok(solid) = mat.clone().downcast::<NSBox>() {
        solid.setCornerRadius(radius);
    }
    content.setWantsLayer(true);
    if let Some(layer) = content.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
    content.addSubview_positioned_relativeTo(&mat, NSWindowOrderingMode::Below, Some(&gpui));
    window.invalidateShadow();
    // Opens as the palette and field menus do: `motion.menu_fade`, eased,
    // no spring, so it is there at once and never delays typing (a 320 ms
    // linear fade with a scale spring settling at ~470 ms read as sluggish).
    animate_as(&window, true, true, t, &mut None);
}
pub fn contents(v: &NSView) -> Retained<NSView> {
    unsafe {
        if objc2::runtime::AnyClass::get(c"NSGlassEffectView")
            .is_some_and(|c| msg_send![v,isKindOfClass:c])
        {
            msg_send![v, contentView]
        } else {
            Retained::retain(v as *const _ as *mut NSView).unwrap()
        }
    }
}
/// Menu, location and view for a deferred context-menu pop-up.
type PendingMenu = (Retained<NSMenu>, NSPoint, Retained<NSView>, Option<String>);
struct TargetState {
    replays: RefCell<HashMap<usize, u64>>,
    /// The host whose keys it replays: a replay completes there at once,
    /// without a turn through the editor's command queue.
    host: RefCell<std::rc::Weak<RefCell<Host>>>,
    commands: Vec<(String, Vec<serde_json::Value>)>,
    sender: Option<async_channel::Sender<Command>>,
    /// A context menu to pop up on the next run-loop turn (outside GPUI's event dispatch).
    pending_menu: RefCell<Option<PendingMenu>>,
    /// A tab-group join (leader session id, this window) for the next run-loop turn.
    join: RefCell<Option<(u64, Retained<NSWindow>)>>,
    /// Active segment index -> index in `TOOLS` (defaults to `0..TOOLS.len()`).
    tool_segments: RefCell<Vec<usize>>,
    toolbar_declaration: RefCell<Option<Vec<serde_json::Value>>>,
    toolbar_disabled: RefCell<std::collections::BTreeSet<String>>,
}
pub(crate) fn coedit_command(tag: isize) -> &'static str {
    match tag {
        1 => "agent.undoTurn",
        2 => "agent.pause",
        3 => "agent.stop",
        _ => "agent",
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellTarget"]
    #[ivars = TargetState]
    struct Target;

    impl Target {
        #[unsafe(method(coedit:))]
        fn coedit(&self, sender: &NSButton) {
            let name = coedit_command(sender.tag());
            crate::telemetry::command(name, pm_telemetry::Via::Toolbar);
            self.send(Command { name: name.into(), args: vec![], token: None });
        }
        #[unsafe(method(act:))]
        fn act(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            if let Some((name, args)) = self.ivars().commands.get(tag as usize) {
                // ⌘, with Settings in front closes Settings (it is known by
                // its identifier: its title is the section's name), and ⌘W
                // closes the window in front (Settings, Error Log, the
                // library, a popped-out viewer), never the project behind it.
                let app = NSApplication::sharedApplication(self.mtm());
                let front = match name.as_str() {
                    "settings" => app
                        .keyWindow()
                        .filter(|w| crate::settings_window::is_settings(w)),
                    n if menu::CLOSES.contains(&n) => front_window_of_its_own(&app),
                    _ => None,
                };
                if let Some(w) = front {
                    w.performClose(None);
                    return;
                }
                // A key equivalent the menu bar matched, or a click in it.
                let via = match app.currentEvent().map(|e| e.r#type()) {
                    Some(NSEventType::KeyDown) => pm_telemetry::Via::Shortcut,
                    _ => pm_telemetry::Via::Menu,
                };
                crate::telemetry::command(name, via);
                self.send(Command { name: name.clone(), args: args.clone(), token: None });
            }
        }
        /// Dynamic menu rows carry their command in `representedObject`.
        #[unsafe(method(actNamed:))]
        fn act_named(&self, sender: &NSMenuItem) {
            let name: Option<Retained<NSString>> = unsafe {
                sender.representedObject().map(|o| Retained::cast_unchecked(o))
            };
            if let Some(name) = name {
                // A row of the menu bar, or of a context menu (whose top
                // menu is not the main menu).
                // SAFETY: plain reads of the item's menu and its parents.
                let mut top = unsafe { sender.menu() };
                while let Some(up) = top.as_ref().and_then(|m| unsafe { m.supermenu() }) {
                    top = Some(up);
                }
                let main = NSApplication::sharedApplication(self.mtm()).mainMenu();
                let via = if top.is_some() && top == main {
                    pm_telemetry::Via::Menu
                } else {
                    pm_telemetry::Via::ContextMenu
                };
                crate::telemetry::command(&name.to_string(), via);
                self.send(Command { name: name.to_string(), args: vec![], token: None });
            }
        }
        #[unsafe(method(declaredToolbarAct:))]
        fn declared_toolbar_act(&self, sender: &NSToolbarItem) {
            toolbar_source::dispatch(self, &sender.itemIdentifier().to_string(), None);
        }
        #[unsafe(method(declaredToolbarGroup:))]
        fn declared_toolbar_group(&self, sender: &NSToolbarItemGroup) {
            toolbar_source::dispatch(self, &sender.itemIdentifier().to_string(), usize::try_from(sender.selectedIndex()).ok());
        }
        #[unsafe(method(declaredToolbarMenu:))]
        fn declared_toolbar_menu(&self, sender: &NSMenuItem) {
            if let Some(key) = sender.representedObject().and_then(|v| v.downcast::<NSString>().ok()) {
                toolbar_source::dispatch(self, &key.to_string(), None);
            }
        }
        /// Layer 1: extension-contributed toolbar buttons carry their command in `identifier`.
        #[unsafe(method(extToolbarAct:))]
        fn ext_toolbar_act(&self, sender: &NSView) {
            if let Some(menu) = sender.menu() {
                let y = if sender.isFlipped() { sender.bounds().size.height } else { 0. };
                menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0., y), Some(sender));
                return;
            }
            if let Some(id) = sender.identifier() {
                let (name, args) = command_and_args(&id.to_string());
                if !name.is_empty() && is_protected_command(&name).is_none() {
                    self.send(Command { name, args, token: None });
                }
            }
        }
        /// A segment of an extension's toolbar cluster (`group`): its
        /// command is the segment's place in the control's identifier.
        #[unsafe(method(extGroupAct:))]
        fn ext_group_act(&self, sender: &NSSegmentedControl) {
            // Toggles (select-any) say which segment flipped against the lit
            // states they were built with (its tag's bits); actions, which.
            let segment = if sender.trackingMode() == NSSegmentSwitchTracking::SelectAny {
                let before = sender.tag();
                let flipped = (0..sender.segmentCount().min(62)).find(|&i| {
                    sender.isSelectedForSegment(i) != (before >> i & 1 == 1)
                });
                let Some(i) = flipped else { return };
                sender.setTag(before ^ (1 << i));
                i
            } else {
                sender.selectedSegment()
            };
            if segment < 0 {
                return;
            }
            let Some(ids) = sender.identifier() else { return };
            let ids = ids.to_string();
            if let Some(id) = ids.split(GROUP_SEPARATOR).nth(segment as usize) {
                let (name, args) = command_and_args(id);
                if !name.is_empty() && is_protected_command(&name).is_none() {
                    self.send(Command { name, args, token: None });
                }
            }
        }
        #[unsafe(method(extToolbarMenuAct:))]
        fn ext_toolbar_menu_act(&self, sender: &NSMenuItem) {
            self.act_named(sel!(actNamed:), sender);
        }
        #[unsafe(method(showPendingMenu:))]
        fn show_pending_menu(&self, _: Option<&AnyObject>) {
            let pending = self.ivars().pending_menu.borrow_mut().take();
            if let Some((menu, at, view, completion)) = pending {
                OPEN_MENU.with(|m| *m.borrow_mut() = Some(menu.clone()));
                let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(&view));
                OPEN_MENU.with(|m| m.borrow_mut().take());
                if let Some(name) = completion {
                    self.send(Command { name, args: vec![], token: None });
                }
            }
        }
        /// The project's name in the bar: its menu, under it (one press).
        #[unsafe(method(projectMenu:))]
        fn project_menu(&self, sender: &NSButton) {
            if let Some(menu) = sender.menu() {
                let h = sender.bounds().size.height;
                let at = if sender.isFlipped() {
                    NSPoint::new(0., h + 4.)
                } else {
                    NSPoint::new(0., -4.)
                };
                OPEN_MENU.with(|m| *m.borrow_mut() = Some(menu.clone()));
                let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(sender));
                OPEN_MENU.with(|m| m.borrow_mut().take());
            }
        }
        /// The storyboard's name field in the bar (`Host::rename_title`):
        /// Return or a click elsewhere names the storyboard, once.
        #[unsafe(method(renameTitle:))]
        fn rename_title(&self, sender: &NSTextField) {
            unsafe { sender.setAction(None) };
            let name = sender.stringValue().to_string();
            self.send(Command { name: "storyboard.rename".into(), args: vec![name.into()], token: None });
        }
        /// Escape in the storyboard's name field keeps the name it had.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn title_field_command(
            &self,
            control: &NSControl,
            _editor: &NSTextView,
            command: objc2::runtime::Sel,
        ) -> bool {
            let escape = command == sel!(cancelOperation:);
            if escape {
                if let Some(field) = control.downcast_ref::<NSTextField>()
                    && let Some(name) = field.placeholderString()
                {
                    field.setStringValue(&name);
                }
                if let Some(window) = control.window() {
                    window.makeFirstResponder(None);
                }
            }
            escape
        }
        /// Create Project, in Export's place while a storyboard shows.
        #[unsafe(method(createProject:))]
        fn create_project(&self, _: &AnyObject) {
            crate::telemetry::command("storyboard.createProject", pm_telemetry::Via::Toolbar);
            self.send(Command { name: "storyboard.createProject".into(), args: vec![], token: None });
        }
        /// A project tab in the toolbar: its window comes forward in the group.
        #[unsafe(method(selectTab:))]
        fn select_tab(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                show_in_tab_group(&window);
            }
            // A project's tab shows the project: Home or a page (the Store,
            // Settings) showing in that window steps aside, whichever window
            // it is. A page is shown only by its own cell.
            let own = unsafe {
                let in_window: bool = msg_send![sender, respondsToSelector: sel!(window)];
                let window: *mut NSWindow = if in_window {
                    msg_send![sender, window]
                } else {
                    std::ptr::null_mut()
                };
                window.as_ref().map(|w| w.windowNumber())
            };
            if own == Some(number) {
                self.send(Command { name: "leaveHome".into(), args: vec![], token: None });
            } else {
                route(number, "leaveHome".into());
            }
        }
        /// A page's cell (Settings, the Store) in the strip: it shows over
        /// the project, as Home does. The tag is its place among the pages.
        #[unsafe(method(selectPage:))]
        fn select_page(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            match foreign_page(tag) {
                // Another tab's page: that tab comes forward and shows it.
                Some((number, index)) => {
                    let app = NSApplication::sharedApplication(self.mtm());
                    if let Some(window) = app.windowWithWindowNumber(number) {
                        select_window_tab(&window);
                    }
                    route(number, format!("showPage:{index}"));
                }
                None => self.send(Command { name: format!("showPage:{tag}"), args: vec![], token: None }),
            }
        }
        #[unsafe(method(closePage:))]
        fn close_page(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            match foreign_page(tag) {
                Some((number, index)) => {
                    route(number, format!("closePage:{index}"));
                }
                None => self.send(Command { name: format!("closePage:{tag}"), args: vec![], token: None }),
            }
        }
        /// A storyboard's cell in the tab strip, right-clicked
        /// (`storyboard_page_menu`): the storyboard shows, then the item
        /// does its job on it, as the bar's title menu does for the
        /// storyboard showing.
        #[unsafe(method(storyboardPage:))]
        fn storyboard_page(&self, sender: &NSMenuItem) {
            let Some(name) = sender
                .representedObject()
                .and_then(|o| o.downcast::<NSString>().ok())
                .map(|n| n.to_string())
            else {
                return;
            };
            crate::telemetry::command(&name, pm_telemetry::Via::ContextMenu);
            let tag = sender.tag();
            match foreign_page(tag) {
                Some((number, index)) => {
                    let app = NSApplication::sharedApplication(self.mtm());
                    if let Some(window) = app.windowWithWindowNumber(number) {
                        select_window_tab(&window);
                    }
                    route(number, format!("showPage:{index}"));
                    route(number, name);
                }
                None => {
                    self.send(Command { name: format!("showPage:{tag}"), args: vec![], token: None });
                    self.send(Command { name, args: vec![], token: None });
                }
            }
        }
        #[unsafe(method(closeTab:))]
        fn close_tab(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            if route(number, "closeTab".into()) {
                return;
            }
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                request_close(&window);
            }
        }
        /// The tab's menu: its file in Finder, or, kept in the library, the
        /// project in Home.
        #[unsafe(method(revealTab:))]
        fn reveal_tab(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            let Some(window) = app.windowWithWindowNumber(number) else {
                return;
            };
            match window.representedURL() {
                Some(url) => {
                    let urls = NSArray::from_retained_slice(&[url]);
                    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
                }
                None => {
                    show_in_tab_group(&window);
                    route(number, "home".into());
                }
            }
        }
        /// The tab's menu: the project file's full path, to paste.
        #[unsafe(method(copyTabPath:))]
        fn copy_tab_path(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            let path = app
                .windowWithWindowNumber(number)
                .and_then(|w| w.representedURL())
                .and_then(|url| url.path());
            if let Some(path) = path {
                let board = NSPasteboard::generalPasteboard();
                board.clearContents();
                unsafe { board.setString_forType(&path, NSPasteboardTypeString) };
            }
        }
        /// The tab's menu: Rename… (the Name row of Settings › Project).
        #[unsafe(method(renameTab:))]
        fn rename_tab(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                show_in_tab_group(&window);
            }
            route(number, "renameProject".into());
        }
        #[unsafe(method(closeOtherTabs:))]
        fn close_other_tabs(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                for other in tab_windows(&window) {
                    if other.windowNumber() != number {
                        request_close(&other);
                    }
                }
            }
        }
        #[unsafe(method(moveTabLeft:))]
        fn move_tab_left(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                move_tab(&window, -1);
            }
        }
        #[unsafe(method(moveTabRight:))]
        fn move_tab_right(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                move_tab(&window, 1);
            }
        }
        #[unsafe(method(moveTabOut:))]
        fn move_tab_out(&self, sender: &AnyObject) {
            let number: isize = unsafe { msg_send![sender, tag] };
            let app = NSApplication::sharedApplication(self.mtm());
            if let Some(window) = app.windowWithWindowNumber(number) {
                detach_tab(&window);
            }
        }
        #[unsafe(method(newTab:))]
        fn new_tab(&self, _: &AnyObject) {
            self.send(Command { name: "newProject".into(), args: vec![], token: None });
        }
        #[unsafe(method(joinPendingTab:))]
        fn join_pending_tab(&self, _: Option<&AnyObject>) {
            if let Some((leader, window)) = self.ivars().join.borrow_mut().take() {
                join_tab_group(leader, &window);
            }
        }
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            // Dynamic rows (representedObject) set their own state when rebuilt.
            let state = active_state();
            let tag = item.tag() as usize;
            let fixed = item.representedObject().is_none();
            if let Some((name, _)) = self.ivars().commands.get(tag).filter(|_| fixed) {
                if name == "addDefaultTransition" {
                    let tooltip = state.transition_refusal.as_deref().map(NSString::from_str);
                    item.setToolTip(tooltip.as_deref());
                }
                // HIG: toggles read as the action they perform.
                match name.as_str() {
                    "toggleSidebar" => item.setTitle(&NSString::from_str(
                        if state.sidebar { "Hide Sidebar" } else { "Show Sidebar" })),
                    "toggleInspector" => item.setTitle(&NSString::from_str(
                        if state.inspector { "Hide Inspector" } else { "Show Inspector" })),
                    n if n.starts_with("tool") => item.setState(if *n == state.tool {
                        NSControlStateValueOn } else { NSControlStateValueOff }),
                    n => item.setState(if state.checked.contains(n) {
                        NSControlStateValueOn } else { NSControlStateValueOff }),
                }
                if let Some(title) = menu::storyboard_title(name, state.storyboard)
                    && item.title().to_string() != title
                {
                    item.setTitle(&NSString::from_str(&title));
                }
                // A sheet holds every command that acts on the window under it
                // (HIG); the app's own and its fields' Edit commands stay.
                let sheet = sheet_up();
                let workspace_history = if let Some(index) =
                    ["contextUndo", "contextRedo"].iter().position(|&n| n == name)
                {
                    // A field's history, or a storyboard's, has no names:
                    // the plain verb.
                    let field = sheet || key_field_editing() || state.storyboard;
                    let workspace = !field && state.workspace_history[index];
                    history_title(item, index, field, workspace, state.interface_history[index]);
                    workspace
                } else {
                    false
                };
                let beside = !sheet
                    || (menu::runs_beside_sheet(name, key_field_editing()) && field_can(name));
                // SAFETY: the item's own menu, read on the main thread.
                let title = unsafe { item.menu() }.map(|m| m.title().to_string()).unwrap_or_default();
                // Menus that dim by state (`STATEFUL_MENUS`), and every menu
                // while a storyboard is in front; the others only for a sheet.
                let stateful = state.storyboard
                    || STATEFUL_MENUS.contains(&title.as_str())
                    || menu::DISPLAY_ONLY.contains(&title.as_str());
                // A storyboard answers its rows in Edit, View and Storyboard
                // (Layer's Delete is the project's).
                let elsewhere = state.storyboard
                    && menu::storyboard_row(name)
                    && !matches!(title.as_str(), "Edit" | "View" | "Storyboard");
                beside
                    && !elsewhere
                    && (workspace_history || !(stateful && state.disabled.contains(name)))
            } else {
                // A row built when its menu opens (a panel, a workspace, a
                // layer kind) names its command; a sheet holds it too.
                let command = item
                    .representedObject()
                    .and_then(|o| o.downcast_ref::<NSString>().map(|s| s.to_string()));
                command.is_none_or(|c| !sheet_up() || menu::runs_beside_sheet(&c, false))
            }
        }

        #[unsafe(method(replayEvent:))]
        fn replay_event(&self,event:&NSEvent){
            let token=self.ivars().replays.borrow_mut().remove(&(event as *const NSEvent as usize));
            let host=self.ivars().host.borrow().upgrade();
            // Typed for a text that has since lost the keyboard (Escape or a
            // click ended it, another app came forward): it goes nowhere, as
            // keys held for a field that never came do; replayed now it would
            // be a shortcut on the canvas.
            let stale=token.is_some_and(|t|host.as_ref().and_then(|h|h.try_borrow_mut().ok()).is_some_and(|mut h|h.typed.remove(&t)&&!h.text_has_keyboard()));
            if !stale{send_replayed(event,host.as_ref());}
            let Some(token)=token else{return};
            // The next key goes on now: a turn through the editor's queue per
            // key let typing fall behind a busy frame (and Escape or a click
            // overtake it). A host being changed hears it through the queue.
            if let Some(mut h)=host.as_ref().and_then(|h|h.try_borrow_mut().ok()){
                h.in_flight.remove(&token);
                h.replayed(token);
                drop(h);
                // The keys queued behind it go on in this same turn.
                if let Some(host)=&host{Host::deliver_waiting(host);}
            }else if let Some(sender)=&self.ivars().sender{let _=sender.try_send(Command{name:"shellReplayComplete".into(),args:vec![],token:Some(token)});}
        }
        /// A Shape variant from the Shape segment's menu.
        #[unsafe(method(shapeVariant:))]
        fn shape_variant(&self, sender: &NSMenuItem) {
            let variant: Option<Retained<NSString>> = unsafe {
                sender.representedObject().map(|o| Retained::cast_unchecked(o))
            };
            if let (Some(variant), Some(tx)) = (variant, &self.ivars().sender) {
                let args = vec![serde_json::Value::from(variant.to_string())];
                crate::telemetry::command("toolShape", pm_telemetry::Via::Toolbar);
                let _ = tx.try_send(Command { name: "toolShape".into(), args, token: None });
            }
        }
        /// A timeline tool from the Select segment's menu: the Select tool,
        /// with the timeline on that edit tool.
        #[unsafe(method(timelineTool:))]
        fn timeline_tool(&self, sender: &NSMenuItem) {
            let command: Option<Retained<NSString>> = unsafe {
                sender.representedObject().map(|o| Retained::cast_unchecked(o))
            };
            if let (Some(command), Some(tx)) = (command, &self.ivars().sender) {
                for name in ["toolSelect".to_owned(), command.to_string()] {
                    crate::telemetry::command(&name, pm_telemetry::Via::Toolbar);
                    let _ = tx.try_send(Command { name, args: vec![], token: None });
                }
            }
        }
        #[unsafe(method(vectorTool:))]
        fn vector_tool(&self, sender: &NSSegmentedControl) {
            if let Some((command, _, _)) = VECTOR_TOOLS.get(sender.selectedSegment() as usize)
                && let Some(tx) = &self.ivars().sender {
                crate::telemetry::command(command, pm_telemetry::Via::Toolbar);
                let _ = tx.try_send(Command { name: (*command).into(), args: vec![], token: None });
            }
        }
        #[unsafe(method(vectorDone:))]
        fn vector_done(&self, _: &NSButton) {
            if let Some(tx) = &self.ivars().sender {
                let _ = tx.try_send(Command { name: "toolSelect".into(), args: vec![], token: None });
            }
        }
        #[unsafe(method(tool:))]
        fn tool(&self, sender: &NSSegmentedControl) {
            let selected = sender.selectedSegment();
            let tool_index = if selected >= 0 {
                let tag = sender.tagForSegment(selected);
                if tag >= 0 && (tag as usize) < TOOLS.len() {
                    tag as usize
                } else {
                    self.ivars()
                        .tool_segments
                        .borrow()
                        .get(selected as usize)
                        .copied()
                        .unwrap_or(selected as usize)
                }
            } else {
                usize::MAX
            };
            if let Some((command, _, _)) = TOOLS.get(tool_index)
                && let Some(tx) = &self.ivars().sender {
                let double_click = NSApplication::sharedApplication(self.mtm())
                    .currentEvent().is_some_and(|event| {
                        matches!(event.r#type(), NSEventType::LeftMouseDown | NSEventType::LeftMouseUp)
                            && event.clickCount() == 2
                    });
                let command = toolbar_click_command(command, double_click);
                crate::telemetry::command(command, pm_telemetry::Via::Toolbar);
                let _ = tx.try_send(Command { name: command.to_string(), args: vec![], token: None });
            }
        }
        #[unsafe(method(flatTool:))]
        fn flat_tool(&self, sender: &NSButton) {
            let tool_index = sender.tag().max(0) as usize;
            if let Some((command, _, _)) = TOOLS.get(tool_index) {
                let double_click = NSApplication::sharedApplication(self.mtm())
                    .currentEvent()
                    .is_some_and(|event| {
                        matches!(
                            event.r#type(),
                            NSEventType::LeftMouseDown | NSEventType::LeftMouseUp
                        ) && event.clickCount() == 2
                    });
                let command = toolbar_click_command(command, double_click);
                crate::telemetry::command(command, pm_telemetry::Via::Toolbar);
                self.send(Command {
                    name: command.to_string(),
                    args: vec![],
                    token: None,
                });
            }
        }
        #[unsafe(method(flatVectorTool:))]
        fn flat_vector_tool(&self, sender: &NSButton) {
            let index = sender.tag().max(0) as usize;
            if let Some((command, _, _)) = VECTOR_TOOLS.get(index) {
                crate::telemetry::command(command, pm_telemetry::Via::Toolbar);
                self.send(Command {
                    name: (*command).into(),
                    args: vec![],
                    token: None,
                });
            }
        }
    }
);
impl Target {
    fn new(
        mtm: MainThreadMarker,
        commands: Vec<(String, Vec<serde_json::Value>)>,
        sender: Option<async_channel::Sender<Command>>,
    ) -> Retained<Self> {
        unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(TargetState {
                    replays: RefCell::new(HashMap::new()),
                    host: RefCell::new(std::rc::Weak::new()),
                    commands,
                    sender,
                    pending_menu: RefCell::new(None),
                    join: RefCell::new(None),
                    tool_segments: RefCell::new(DEFAULT_TOOL_SEGMENTS.to_vec()),
                    toolbar_declaration: RefCell::default(),
                    toolbar_disabled: RefCell::default(),
                })),
                init
            ]
        }
    }
    fn send(&self, cmd: Command) {
        if let Some(tx) = &self.ivars().sender {
            let _ = tx.try_send(cmd);
        } else {
            active_send(cmd);
        }
    }
}
/// Editor windows share one tab identity (`tab_windows`, Merge All Windows).
const EDITOR_TABBING: &str = "com.powermove.native.editor";
/// An editor window never becomes a tab on the system's own initiative, in
/// either mode: in Tabs mode the app puts a project's window in the tab group
/// of the window in use (`join_tab_group`, an explicit `addTabbedWindow`,
/// which the setting does not stop), so a window showing Home never stands in
/// a tab bar as a "Home" tab (H3); in Separate windows mode nothing joins.
pub fn editor_window_tabbing(window: &NSWindow) {
    window.setTabbingIdentifier(&NSString::from_str(EDITOR_TABBING));
    window.setTabbingMode(NSWindowTabbingMode::Disallowed);
}
/// The "Open projects in" setting changed. The next project opened follows
/// it; windows already open: switching to Separate windows gives every tab a
/// window of its own (none closes), switching to Tabs leaves separate windows
/// as they are (Window ▸ Merge All Windows joins them).
pub fn apply_tabs_mode(tabs: bool) {
    crate::set_tabs_mode(tabs);
    if tabs {
        // Back to Tabs: the separate windows become tabs of the one in use.
        merge_all_windows(None);
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    for window in app.windows().to_vec() {
        if window.tabbingIdentifier().to_string() != EDITOR_TABBING {
            continue;
        }
        let group = tab_windows(&window);
        // The windows the tabs become cascade from the first, so each one
        // shows instead of lying exactly over it.
        let mut at = window.cascadeTopLeftFromPoint(NSPoint::ZERO);
        for other in group.iter().skip(1) {
            // A tab with no project (Home alone, never shown as a tab) goes;
            // a project's tab becomes its own window.
            if HOME_WINDOWS.with(|h| h.borrow().contains(&other.windowNumber())) {
                request_close(other);
            } else {
                detach_tab(other);
                at = other.cascadeTopLeftFromPoint(at);
                route(other.windowNumber(), "persistSession".into());
            }
        }
    }
}
/// `window` (one tab, out of any group it was in) joins `into`'s tab group
/// at its end, so a group put back together keeps its order. The tabs of
/// both groups draw their strips again and record their group and place in
/// the session.
fn add_tab(into: &NSWindow, window: &NSWindow) {
    if tab_windows(into)
        .iter()
        .any(|t| t.windowNumber() == window.windowNumber())
    {
        return;
    }
    let left: Vec<isize> = tab_windows(window)
        .iter()
        .map(|t| t.windowNumber())
        .filter(|n| *n != window.windowNumber())
        .collect();
    // A restored tab takes its own place among the restored tabs already
    // there (the front one opens early); any other joins at the end.
    let places = RESTORE_TAB_INDEX.with(|m| {
        let m = m.borrow();
        let existing: Vec<Option<usize>> = tab_windows(into)
            .iter()
            .map(|t| m.get(&t.windowNumber()).copied())
            .collect();
        m.get(&window.windowNumber())
            .and_then(|index| tab_insert_index(&existing, *index))
            .filter(|at| *at < existing.len())
    });
    match places {
        Some(at) => unsafe {
            let group: *mut AnyObject = msg_send![into, tabGroup];
            let _: () = msg_send![group, insertWindow: window, atIndex: at as isize];
        },
        None => {
            let last = tab_windows(into).pop().unwrap_or_else(|| unsafe {
                Retained::retain(into as *const _ as *mut NSWindow).unwrap()
            });
            last.addTabbedWindow_ordered(window, NSWindowOrderingMode::Above);
        }
    }
    hide_system_tab_bar(window);
    hide_system_tab_bar(into);
    let numbers: Vec<isize> = tab_windows(into)
        .iter()
        .map(|t| t.windowNumber())
        .chain(left)
        .collect();
    for number in numbers {
        route(number, "syncTabs".into());
        route(number, "persistSession".into());
    }
}
/// The editor window whose tab strip (its toolbar) lies under `at` (screen
/// coordinates), topmost first, outside `from`'s own tab group.
fn strip_under(at: NSPoint, from: &NSWindow) -> Option<Retained<NSWindow>> {
    let app = NSApplication::sharedApplication(from.mtm());
    let own: Vec<isize> = tab_windows(from).iter().map(|t| t.windowNumber()).collect();
    app.orderedWindows().to_vec().into_iter().find(|w| {
        let f = w.frame();
        w.isVisible()
            && !own.contains(&w.windowNumber())
            && ROUTES.with(|r| r.borrow().contains_key(&w.windowNumber()))
            && at.x >= f.origin.x
            && at.x <= f.origin.x + f.size.width
            && at.y <= f.origin.y + f.size.height
            && at.y >= f.origin.y + f.size.height - STRIP_REACH
    })
}
/// Window ▸ Merge All Windows, and Tabs chosen again: every editor window
/// becomes a tab of `into`'s group (else the key editor window's), in the
/// order the windows stand. A window showing only Home closes instead, as
/// it never stands as a tab. Tabs mode only.
pub fn merge_all_windows(into: Option<&NSWindow>) {
    if !crate::tabs_mode() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let editor = |w: &NSWindow| ROUTES.with(|r| r.borrow().contains_key(&w.windowNumber()));
    let ordered: Vec<Retained<NSWindow>> = app
        .orderedWindows()
        .to_vec()
        .into_iter()
        .filter(|w| editor(w) && w.isVisible())
        .collect();
    let target = into
        .map(|w| unsafe { Retained::retain(w as *const _ as *mut NSWindow).unwrap() })
        .or_else(|| app.keyWindow().filter(|w| editor(w)))
        .or_else(|| ordered.first().cloned());
    let Some(target) = target else {
        return;
    };
    let home = |w: &NSWindow| HOME_WINDOWS.with(|h| h.borrow().contains(&w.windowNumber()));
    for window in &ordered {
        if tab_windows(&target)
            .iter()
            .any(|t| t.windowNumber() == window.windowNumber())
        {
            continue;
        }
        if home(window) && tab_windows(window).len() == 1 {
            request_close(window);
            continue;
        }
        for tab in tab_windows(window) {
            add_tab(&target, &tab);
        }
    }
    if app.isActive() {
        gpui_macos::child_window::present(&target, true);
    }
}
fn join_tab_group(leader: u64, window: &NSWindow) -> bool {
    let mtm = MainThreadMarker::new().unwrap();
    let number = WINDOW_IDS.with(|m| {
        m.borrow()
            .iter()
            .find(|(_, id)| **id == leader)
            .map(|(n, _)| *n)
    });
    let Some(number) = number else { return false };
    let app = NSApplication::sharedApplication(mtm);
    let Some(lead) = app.windowWithWindowNumber(number) else {
        return false;
    };
    if lead.windowNumber() == window.windowNumber() {
        return false;
    }
    add_tab(&lead, window);
    // While a launch's front window opens its project, its tab stays the one
    // shown: a restored tab that joins after it opens behind it.
    let front = front_restoring()
        .and_then(session_window)
        .filter(|front| {
            front.windowNumber() != window.windowNumber()
                && tab_windows(&lead).iter().any(|t| t.windowNumber() == front.windowNumber())
        });
    let window: &NSWindow = front.as_deref().unwrap_or(window);
    if app.isActive() {
        gpui_macos::child_window::present(window, true);
    } else {
        // Opened while another app is in front (a file opened from Finder or
        // a launcher): it is the tab shown and the key window when the app
        // is brought forward, not the tab that was key before (U3).
        select_in_background(window);
    }
    true
}
/// The app is not active: `window` becomes its group's tab shown and the key
/// window for when the app comes forward, staying where it stands among
/// other apps' windows. Selecting a tab orders its window front, which for
/// an inactive app is above every other app's windows: it goes back just
/// above the app's own front editor window, or behind, as `present` puts an
/// inactive app's window.
fn select_in_background(window: &NSWindow) {
    // Picking a tab orders its window in, which unhides a hidden app.
    if gpui_macos::child_window::app_hidden() {
        let window = objc2::rc::Weak::from(window);
        gpui_macos::child_window::when_shown(move || {
            if let Some(window) = window.load() {
                select_in_background(&window);
            }
        });
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let tabs: Vec<isize> = tab_windows(window)
        .iter()
        .map(|w| w.windowNumber())
        .collect();
    // Only the app's editor windows count: a pop-up or helper window can
    // stand above other apps' windows, and going above it would too.
    let front = app.orderedWindows().to_vec().into_iter().find(|w| {
        w.isVisible()
            && w.windowNumber() != window.windowNumber()
            && !tabs.contains(&w.windowNumber())
            && ROUTES.with(|r| r.borrow().contains_key(&w.windowNumber()))
    });
    unsafe {
        let group: *mut AnyObject = msg_send![window, tabGroup];
        if !group.is_null() {
            let _: () = msg_send![group, setSelectedWindow: window];
        }
    }
    match front {
        Some(front) => {
            window.orderWindow_relativeTo(NSWindowOrderingMode::Above, front.windowNumber())
        }
        None => window.orderBack(None),
    }
    window.makeKeyWindow();
}
/// `SEL *` out-parameter of `menuHasKeyEquivalent:forEvent:target:action:`
/// (objc2's `Sel` has no `RefEncode`, so `*mut Sel` cannot be declared directly).
#[repr(transparent)]
struct SelOut(*mut std::ffi::c_void);
unsafe impl objc2::encode::Encode for SelOut {
    const ENCODING: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Sel);
}
/// Kinds of menus with a delegate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKind {
    /// Shortcuts are displayed but never matched (resolver-only W1 chords).
    DisplayOnly,
    Panels,
    Workspaces,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellMenuDelegate"]
    #[ivars = MenuKind]
    struct MenuDelegate;
    unsafe impl NSObjectProtocol for MenuDelegate {}
    unsafe impl NSMenuDelegate for MenuDelegate {
        /// Returning NO stops AppKit from matching this menu's key equivalents.
        /// The shell's ordered resolver is the only key path for these chords,
        /// so a declined key replays to the focused control instead of a menu.
        #[unsafe(method(menuHasKeyEquivalent:forEvent:target:action:))]
        fn has_key_equivalent(
            &self,
            _: &NSMenu,
            _: &NSEvent,
            _: *mut *mut AnyObject,
            _: SelOut,
        ) -> bool {
            false
        }
        #[unsafe(method(menuNeedsUpdate:))]
        fn needs_update(&self, menu: &NSMenu) {
            rebuild_menu(menu, *self.ivars());
        }
    }
);
impl MenuDelegate {
    fn new(mtm: MainThreadMarker, kind: MenuKind) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(kind)), init] }
    }
}
fn named_item(mtm: MainThreadMarker, label: &str, command: &str) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(label),
            Some(sel!(actNamed:)),
            &NSString::from_str(""),
        )
    };
    unsafe {
        item.setRepresentedObject(Some(&NSString::from_str(command)));
    }
    MENU_TARGET.with(|t| {
        if let Some(t) = &*t.borrow() {
            unsafe { item.setTarget(Some(t)) };
        }
    });
    item
}
/// The strip's page cells (window, place, title, lit): this window's pages,
/// then the other tabs' pages it does not have. A page is one cell for the
/// group, the front tab's when it has it open: two tabs with the Store open
/// show one Store cell, not two.
fn strip_pages(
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
fn rebuild_menu(menu: &NSMenu, kind: MenuKind) {
    let mtm = MainThreadMarker::new().unwrap();
    let state = active_state();
    match kind {
        MenuKind::DisplayOnly => {}
        MenuKind::Workspaces => {
            menu.removeAllItems();
            for item in workspace_menu(&state) {
                menu.addItem(&item);
            }
        }
        MenuKind::Panels => {
            menu.removeAllItems();
            for (id, title) in &state.panels {
                let item = named_item(mtm, title, &format!("panel:toggle:{id}"));
                item.setState(if state.open.contains(id) {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                menu.addItem(&item);
            }
        }
    }
}
/// Window ▸ Workspace: built-ins, then saved workspaces (current one
/// checked), then Save / Delete / Reset.
fn workspace_menu(state: &MenuState) -> Vec<Retained<NSMenuItem>> {
    let mtm = MainThreadMarker::new().unwrap();
    let mut items = vec![];
    let mut builtin = true;
    for (id, name, b) in &state.workspaces {
        if builtin && !b {
            items.push(NSMenuItem::separatorItem(mtm));
        }
        builtin = *b;
        let item = named_item(mtm, name, &format!("workspace:{id}"));
        item.setState(if *id == state.workspace {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        items.push(item);
    }
    items.push(NSMenuItem::separatorItem(mtm));
    items.push(named_item(mtm, "Save Workspace…", "layout:save"));
    items.push(named_item(mtm, "Edit Workspace JSON…", "layout:edit"));
    let delete = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Delete Workspace"),
            None,
            &NSString::from_str(""),
        )
    };
    let names = NSMenu::new(mtm);
    for (id, name, _) in state.workspaces.iter().filter(|w| !w.2) {
        names.addItem(&named_item(mtm, name, &format!("layout:delete:{id}")));
    }
    delete.setSubmenu(Some(&names));
    delete.setEnabled(state.workspaces.iter().any(|w| !w.2));
    items.push(delete);
    items.push(named_item(mtm, "Reset Workspace", "layout:reset"));
    items
}
/// The tools the Tools item can show: stock shows the first
/// [`STOCK_TOOLS`]; an extension picks others with `toolbar.modify("tools",
/// { segments })`. A segment's tag is its index here.
const TOOLS: [(&str, &str, &str); 8] = [
    ("toolSelect", "cursorarrow", "Select (V)"),
    ("toolAnchor", "scope", "Anchor (Y)"),
    ("toolShape", "square.on.circle", "Shape (Q)"),
    ("toolPen", "pencil.tip", "Pen (G)"),
    ("toolText", "textformat", "Text (⌘T)"),
    ("toolHand", "hand.raised", "Hand (H)"),
    ("toolZoom", "magnifyingglass", "Zoom (Z)"),
    ("toolRotate", "rotate.right", "Rotate (W)"),
];
const DEFAULT_TOOL_SEGMENTS: [usize; 5] = [0, 1, 2, 3, 4];
const STOCK_TOOLS: usize = 5;

fn tool_index_from_name(name: &str) -> Option<usize> {
    match name.trim().to_ascii_lowercase().as_str() {
        "select" | "toolselect" => Some(0),
        "anchor" | "toolanchor" => Some(1),
        "shape" | "toolshape" => Some(2),
        "pen" | "toolpen" => Some(3),
        "text" | "tooltext" => Some(4),
        "hand" | "toolhand" => Some(5),
        "zoom" | "toolzoom" => Some(6),
        "rotate" | "toolrotate" => Some(7),
        _ => None,
    }
}

/// The segment showing `TOOLS[tool]`, if the Tools item shows it.
fn tool_segment(control: &NSSegmentedControl, tool: isize) -> Option<isize> {
    (0..control.segmentCount()).find(|&i| control.tagForSegment(i) == tool)
}

/// Segment `segment` shows `TOOLS[tool]`, a menu's room kept for the tools
/// with variants.
fn show_tool_segment(control: &SegmentedControl, segment: isize, tool: isize, tokens: &Tokens) {
    let (_, symbol, label) = TOOLS[tool as usize];
    control.setTag_forSegment(tool, segment);
    control.set_segment_image(segment, &toolbar_symbol(symbol, label, tokens), label);
    control.setToolTip_forSegment(Some(&NSString::from_str(label)), segment);
    // Keep the symbol at the same size when a segment has a menu.
    let width = TOOL_SEGMENT
        + if VARIANT_SEGMENTS.contains(&tool) {
            SEGMENT_MENU_INDICATOR
        } else {
            0.
        };
    control.setWidth_forSegment(width, segment);
    control.setImageScaling_forSegment(NSImageScaling::ScaleNone, segment);
}
const VECTOR_TOOLS: [(&str, &str, &str); 4] = [
    ("toolEditPoints", "cursorarrow", "Move Points"),
    ("toolPen", "pencil.tip", "Pen (G)"),
    ("toolBend", "vector.bend", "Bend"),
    ("toolCut", "scissors", "Cut"),
];

fn toolbar_stack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setAlignment(NSLayoutAttribute::CenterY);
    stack.setSpacing(spacing);
    stack.setDetachesHiddenViews(true);
    stack
}


fn vector_segments(group: &NSStackView) -> Option<Retained<SegmentedControl>> {
    group.arrangedSubviews().to_vec().first()?.clone().downcast().ok()
}
/// The Shape tool's variants: id, menu label, symbol.
pub const SHAPES: [(&str, &str, &str); 5] = [
    ("rect", "Rectangle", "square"),
    ("rounded", "Rounded Rectangle", "app"),
    ("ellipse", "Ellipse", "circle"),
    ("polygon", "Polygon", "hexagon"),
    ("star", "Star", "star"),
];
/// `TOOLS` indices (and stock segments) of the tools with variant menus.
const SHAPE_SEGMENT: isize = 2;
/// The Select segment also holds the timeline's edit tools
/// (`menu::TIMELINE_TOOLS`); its symbol follows the active one, as the Shape
/// segment's follows its variant.
const SELECT_SEGMENT: isize = 0;
/// Segments with a variants menu and its chevron.
const VARIANT_SEGMENTS: [isize; 2] = [SELECT_SEGMENT, SHAPE_SEGMENT];
/// A toolbar tool segment's width, before its optional menu indicator.
const TOOL_SEGMENT: f64 = 34.;
/// The toolbar's symbol buttons: name (a `TOOLBAR` slot, whose index is the
/// item's tag), symbol, label.
const TOOLBAR_BUTTONS: [(&str, &str, &str); 4] = [
    ("agent", "sparkles", "Agent"),
    ("export", "square.and.arrow.up", "Export"),
    ("panelLibrary", "square.grid.2x2", "Panels"),
    ("settings", "gearshape", "Settings"),
];
#[cfg(test)]
mod strip_page_tests {
    /// Two tabs with the Store open: one Store cell, the front tab's (lit
    /// when it shows); a page only another tab has is still listed.
    #[test]
    fn a_page_open_in_two_tabs_is_one_cell_the_front_tabs() {
        let store = || ("store".to_owned(), "Store".to_owned());
        let other = || ("other".to_owned(), "Other".to_owned());
        let cells = super::strip_pages(1, &[store()], Some(0), &[(2, vec![store(), other()])]);
        assert_eq!(
            cells,
            vec![(1, 0, "Store".into(), true), (2, 1, "Other".into(), false)]
        );
        // The front tab without it: the other tab's cell, unlit.
        let cells = super::strip_pages(1, &[], None, &[(2, vec![store()]), (3, vec![store()])]);
        assert_eq!(cells, vec![(2, 0, "Store".into(), false)]);
    }
}
#[cfg(test)]
mod toolbar_tag_tests {
    #[test]
    fn toolbar_tool_group_keeps_only_select_anchor_shape_pen_and_text() {
        // Stock shows the first five; Hand, Zoom and Rotate are there for
        // an extension's `segments`.
        assert_eq!(
            &super::TOOLS.map(|(command, _, _)| command)[..super::STOCK_TOOLS],
            &["toolSelect", "toolAnchor", "toolShape", "toolPen", "toolText"],
        );
        assert_eq!(
            &super::TOOLS.map(|(command, _, _)| command)[super::STOCK_TOOLS..],
            &["toolHand", "toolZoom", "toolRotate"],
        );
        assert_eq!(super::TOOLS[super::SHAPE_SEGMENT as usize].0, "toolShape");
        assert!(super::TOOLBAR.contains(&"add"));
        assert_eq!(super::tool_segments(&[]), [0, 1, 2, 3, 4]);
        let tools = |segments: &[&str]| {
            super::tool_segments(&[super::ExtensionToolbarMod {
                target: "tools".into(),
                segments: Some(segments.iter().map(|s| s.to_string()).collect()),
                ..Default::default()
            }])
        };
        assert_eq!(tools(&["toolZoom", "toolSelect", "toolZoom", "toolNope"]), [6, 0]);
        assert_eq!(tools(&["toolNope"]), [0, 1, 2, 3, 4], "nothing known: stock");
    }

    #[test]
    fn vector_toolbar_keeps_the_four_tools_in_the_designed_order() {
        assert_eq!(
            super::VECTOR_TOOLS.map(|(command, _, _)| command),
            ["toolEditPoints", "toolPen", "toolBend", "toolCut"],
        );
    }

    /// Each button the toolbar builds has a tag (its `TOOLBAR` slot);
    /// one without would stop the window from opening.
    #[test]
    fn every_toolbar_button_has_a_slot() {
        assert!(super::TOOLBAR.contains(&"home"));
        for (name, ..) in super::TOOLBAR_BUTTONS {
            assert!(super::TOOLBAR.contains(&name), "{name}");
        }
    }
    /// The bar shows every slot but Home (the strip's first cell) once, in
    /// the order the toolbar lays out.
    /// A top-bar page tab runs its command with the page it names, as the
    /// window's rails do; a plain command runs with none.
    #[test]
    fn a_toolbar_control_carries_its_command_arguments() {
        let id = format!("workspace.activate{}{}", super::COMMAND_ARGS, serde_json::json!("ws1"));
        assert_eq!(
            super::command_and_args(&id),
            ("workspace.activate".to_owned(), vec![serde_json::json!("ws1")])
        );
        let id = format!("agent.ask{}{}", super::COMMAND_ARGS, serde_json::json!(["Cut it", 2]));
        assert_eq!(super::command_and_args(&id).1, vec![serde_json::json!("Cut it"), serde_json::json!(2)]);
        assert_eq!(super::command_and_args("timeline.tool:split"), ("timeline.tool:split".to_owned(), vec![]));
    }

    #[test]
    fn the_toolbar_order_holds_every_slot_once() {
        let shown: Vec<_> = super::TOOLBAR_ORDER
            .iter()
            .filter(|s| !s.starts_with('\0'))
            .copied()
            .collect();
        let slots: Vec<_> = super::TOOLBAR.iter().skip(1).copied().collect();
        assert_eq!(shown, slots);
    }
}
const TOOLBAR: [&str; 9] = [
    "home",
    "title",
    "tools",
    "add",
    "tasks",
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
const ADD_3D_TAG: isize = 3001;
/// One open project in the toolbar's tab strip.
#[derive(Clone, Debug, PartialEq)]
struct Tab {
    window: isize,
    title: String,
    edited: bool,
    selected: bool,
    /// The project's file, when it has one (the window's represented URL).
    file: Option<String>,
}
/// What a strip cell holds, told by a small glyph before its name as Home's
/// cards tell them apart: a project, or a storyboard (Home's board mark).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabKind {
    Project,
    Storyboard,
}
impl TabKind {
    fn symbol(self) -> &'static str {
        match self {
            TabKind::Project => "film",
            TabKind::Storyboard => "rectangle.on.rectangle.angled",
        }
    }
    /// What VoiceOver says the cell is, after its name.
    fn role(self) -> &'static str {
        match self {
            TabKind::Project => "project tab",
            TabKind::Storyboard => "storyboard tab",
        }
    }
}
/// Whether `window`'s tab strip floats over a storyboard (its toolbar's
/// title item is bordered: the system's glass group).
fn floats(window: Option<&NSWindow>) -> bool {
    window.and_then(|w| w.toolbar()).is_some_and(|toolbar| {
        toolbar
            .items()
            .iter()
            .any(|item| item.itemIdentifier().to_string() == "title" && item.isBordered())
    })
}
struct TabIvars {
    /// A project tab's close button, at the trailing end under the pointer.
    /// Home and the strip's own buttons have none.
    close: Option<Retained<NSButton>>,
    /// The title (a project) or the glyph button (Home, the strip's own
    /// buttons): its ink follows the cell's state.
    label: Retained<NSView>,
    /// The title's mask: its end fades out under the close button.
    fade: Option<Retained<CAGradientLayer>>,
    /// What the tab holds, before its title (`TabKind`): inked as the title.
    kind: RefCell<Option<Retained<NSImageView>>>,
    edited: bool,
    /// The project asks something only its tab shows (a Recover question in
    /// a tab behind): the dot is the accent, before an edited one.
    attention: bool,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    /// Carried along the strip by the pointer.
    lifted: Cell<bool>,
    control_style: RefCell<Option<ResolvedControlStyle>>,
}
define_class!(
    /// One cell of the toolbar's project strip: a project tab (its title,
    /// with the close button or the edited dot in the leading slot) or Home.
    /// The cell draws its own state: the selected one is a raised neutral
    /// pill, concentric with the toolbar's glass (`TAB_INSET` inside it on
    /// every side); the one under the pointer is a wash of the same shape.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellTab"]
    #[ivars = TabIvars]
    struct TabView;
    impl TabView {
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            for area in self.trackingAreas().to_vec() {
                self.removeTrackingArea(&area);
            }
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    <NSTrackingArea as objc2::AllocAnyThread>::alloc(),
                    self.bounds(),
                    NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::ActiveAlways
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
        }
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.hover(true);
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.hover(false);
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw();
        }
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.restyle();
        }
        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.restyle();
        }
    }
);
impl TabView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        label: Retained<NSView>,
        close: Option<Retained<NSButton>>,
        fade: Option<Retained<CAGradientLayer>>,
        edited: bool,
        selected: bool,
        attention: bool,
    ) -> Retained<Self> {
        unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(TabIvars {
                    close,
                    label,
                    fade,
                    kind: RefCell::new(None),
                    edited,
                    attention,
                    selected: Cell::new(selected),
                    hovered: Cell::new(false),
                    lifted: Cell::new(false),
                    control_style: RefCell::new(None),
                })),
                initWithFrame: frame
            ]
        }
    }
    fn hover(&self, hovered: bool) {
        self.ivars().hovered.set(hovered);
        self.reveal(hovered);
        self.restyle();
    }
    /// Keep the close target fixed as the pointer enters and leaves.
    fn reveal(&self, shown: bool) {
        let TabIvars {
            close, fade, label, ..
        } = self.ivars();
        let Some(close) = close else {
            return;
        };
        let rest = self.bounds().size.width - TAB_CLOSE_PAD - TAB_CLOSE;
        close.setFrameOrigin(NSPoint::new(rest, close.frame().origin.y));
        close.setAlphaValue(if shown { 1. } else { 0. });
        if let Some(fade) = fade {
            let frame = label.frame();
            let at = |x: f64| ((x - frame.origin.x) / frame.size.width.max(1.)).clamp(0., 1.);
            let (from, to) = if shown {
                (at(rest - TAB_FADE), at(rest))
            } else {
                (1., 1.)
            };
            let stops = [0., from, to, 1.].map(NSNumber::new_f64);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            fade.setLocations(Some(&NSArray::from_retained_slice(&stops)));
            CATransaction::commit();
        }
    }
    /// The tab's kind glyph, placed by the strip before the title.
    fn set_kind(&self, glyph: Retained<NSImageView>) {
        self.addSubview(&glyph);
        *self.ivars().kind.borrow_mut() = Some(glyph);
    }
    fn select(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            self.restyle();
        }
    }
    fn set_control_style(&self, style: Option<ResolvedControlStyle>) {
        if *self.ivars().control_style.borrow() != style {
            *self.ivars().control_style.borrow_mut() = style;
            self.restyle();
        }
    }
    /// The ink of the title or glyph for the cell's state, and a repaint.
    /// The showing project's title is the primary ink; every other title
    /// and glyph is muted, and a step quieter in a background window.
    fn restyle(&self) {
        let TabIvars {
            label,
            close,
            selected,
            control_style,
            ..
        } = self.ivars();
        let active = self.window().is_none_or(|w| w.isMainWindow());
        let style_guard = control_style.borrow();
        let custom = style_guard
            .as_ref()
            .filter(|s| s.wants_flat_native_replacement());
        let ink = if let Some(s) = custom {
            let rgb = if selected.get() {
                s.active_text_color.or(s.text_color)
            } else {
                s.text_color.or(s.muted_text_color)
            };
            rgb.map(native_color).unwrap_or_else(|| {
                if selected.get() {
                    NSColor::labelColor()
                } else {
                    NSColor::secondaryLabelColor()
                }
            })
        } else if floats(self.window().as_deref()) {
            // Floating over a board's pictures every title keeps label ink
            // (the showing tab is marked by its pill): secondary and the
            // background window's tertiary ink sink into bright footage.
            NSColor::labelColor()
        } else {
            match (selected.get(), active) {
                (true, true) => NSColor::labelColor(),
                (true, false) | (false, true) => NSColor::secondaryLabelColor(),
                (false, false) => NSColor::tertiaryLabelColor(),
            }
        };
        if let Some(text) = label.downcast_ref::<NSTextField>() {
            text.setTextColor(Some(&ink));
        } else if let Some(button) = label.downcast_ref::<NSButton>() {
            button.setContentTintColor(Some(&ink));
        }
        if let Some(kind) = self.ivars().kind.borrow().as_ref() {
            kind.setContentTintColor(Some(&ink));
        }
        if let Some(close) = close {
            let close_ink = custom
                .and_then(|s| s.muted_text_color.or(s.text_color))
                .map(native_color)
                .unwrap_or_else(NSColor::secondaryLabelColor);
            close.setContentTintColor(Some(&close_ink));
        }
        self.setNeedsDisplay(true);
    }
    /// One soft neutral fill, straight on the toolbar: the showing project
    /// (or Home), the cell under the pointer, and a step deeper for a tab
    /// carried along the strip. No edge, no shadow, never the accent. An
    /// edited project carries a dot before its title.
    fn draw(&self) {
        let TabIvars {
            selected,
            hovered,
            lifted,
            edited,
            attention,
            control_style,
            ..
        } = self.ivars();
        let dark = dark_appearance(self);
        let active = self.window().is_none_or(|w| w.isMainWindow());
        let bounds = self.bounds();
        let style_guard = control_style.borrow();
        if let Some(s) = style_guard
            .as_ref()
            .filter(|s| s.wants_flat_native_replacement())
        {
            let radius = f64::from(s.radius);
            let shape = || {
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius)
            };
            let fill_rgb = if selected.get() || lifted.get() {
                s.selected_fill.or(s.active_fill).or(s.fill)
            } else if hovered.get() {
                s.hover_fill.or(s.fill)
            } else if s.material == ControlMaterial::Transparent {
                None
            } else {
                s.fill
            };
            if let Some(rgb) = fill_rgb {
                native_color(rgb)
                    .colorWithAlphaComponent(f64::from(s.opacity))
                    .setFill();
                shape().fill();
            }
            if s.border_width > 0.0
                && let Some(border_rgb) = s.border_color
            {
                let stroke_rect = NSRect::new(
                    NSPoint::new(
                        bounds.origin.x + 0.5 * f64::from(s.border_width),
                        bounds.origin.y + 0.5 * f64::from(s.border_width),
                    ),
                    NSSize::new(
                        (bounds.size.width - f64::from(s.border_width)).max(0.0),
                        (bounds.size.height - f64::from(s.border_width)).max(0.0),
                    ),
                );
                let stroke_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    stroke_rect,
                    radius,
                    radius,
                );
                stroke_path.setLineWidth(f64::from(s.border_width));
                native_color(border_rgb).setStroke();
                stroke_path.stroke();
            }
        } else if selected.get() || hovered.get() || lifted.get() {
            let shape = || {
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    bounds, TAB_RADIUS, TAB_RADIUS,
                )
            };
            if lifted.get() {
                // Carried over its neighbours: their titles do not show
                // through it.
                NSColor::windowBackgroundColor().setFill();
                shape().fill();
            }
            let ink = if dark { 1. } else { 0. };
            let alpha = match (lifted.get(), active) {
                (true, _) => pm_design::tab::FILL_LIFTED,
                (false, true) => pm_design::tab::FILL,
                (false, false) => pm_design::tab::FILL_INACTIVE,
            } as f64;
            NSColor::colorWithSRGBRed_green_blue_alpha(ink, ink, ink, alpha).setFill();
            shape().fill();
        }
        if *edited || *attention {
            if *attention {
                NSColor::controlAccentColor()
            } else if active {
                NSColor::secondaryLabelColor()
            } else {
                NSColor::tertiaryLabelColor()
            }
            .setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(TAB_PAD, ((bounds.size.height - TAB_DOT) / 2.).round()),
                NSSize::new(TAB_DOT, TAB_DOT),
            ))
            .fill();
        }
    }
}
/// A colour as a stop of a gradient mask (a `CGColor` in an array).
pub(crate) fn mask_stop(color: &NSColor) -> Retained<AnyObject> {
    let color = color.CGColor();
    unsafe { Retained::retain((&*color as *const _ as *mut AnyObject).cast()).unwrap() }
}
/// How much of a popup's list fades out at its bottom edge while more rows
/// lie below.
const POPUP_FADE: f64 = 20.;
/// Whether `view` draws in a dark appearance.
fn dark_appearance(view: &NSView) -> bool {
    let list = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
    view.effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&list))
        .is_some_and(|n| n.to_string().contains("Dark"))
}
define_class!(
    /// The project strip, straight on the toolbar with no glass of its own:
    /// Home, a scrollable viewport for the tabs, then the project list
    /// (during overflow) and New Project.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellTabStrip"]
    struct TabStrip;
    impl TabStrip {
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            true
        }
    }
);
fn strip_document(strip: &NSView) -> Retained<NSView> {
    TabScroll::find(strip)
        .and_then(|scroll| scroll.documentView())
        .unwrap_or_else(|| objc2::Message::retain(strip))
}

/// The project tabs of `strip`, in the order they stand.
fn strip_tabs(strip: &NSView) -> Vec<Retained<TabView>> {
    let mut tabs: Vec<Retained<TabView>> = strip_document(strip)
        .subviews()
        .to_vec()
        .into_iter()
        .filter_map(|v| v.downcast::<TabView>().ok())
        .collect();
    tabs.sort_by(|a, b| a.frame().origin.x.total_cmp(&b.frame().origin.x));
    tabs
}
define_class!(
    /// A project tab's button: the whole cell, drawing nothing itself (the
    /// cell draws the pill, a label the title). It tracks the pointer itself,
    /// so a tab can be dragged along the strip to reorder it: a button's own
    /// tracking swallows the drag.
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellTabButton"]
    struct TabButton;
    impl TabButton {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self.action() == Some(sel!(selectTab:)) {
                track_tab(self, event);
            } else {
                unsafe { let _: () = msg_send![super(self), mouseDown: event]; }
            }
        }
        /// The middle button is the tab's own: it closes on release.
        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() != 2 {
                unsafe {
                    let _: () = msg_send![super(self), otherMouseDown: event];
                }
            }
        }
        /// Middle-click closes the tab, or the page, as v1's tabs did.
        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            if event.buttonNumber() != 2 || !self.mouse_inRect(local, self.bounds()) {
                return;
            }
            let close = match self.action() {
                Some(a) if a == sel!(selectTab:) => sel!(closeTab:),
                Some(a) if a == sel!(selectPage:) => sel!(closePage:),
                _ => return,
            };
            unsafe {
                let _: bool = msg_send![self, sendAction: close, to: self.target().as_deref()];
            }
        }
    }
);
/// The pointer on a tab until it lifts. Released in place it selects the tab.
/// Past `TAB_DRAG_SLOP` it carries the tab along the strip: the others slide
/// to make room where it would land, and the drop moves its window to that
/// place in the tab group.
fn track_tab(button: &TabButton, down: &NSEvent) {
    let (Some(window), Some(tab)) = (button.window(), unsafe { button.superview() }) else {
        return;
    };
    let Some(strip) = (unsafe { tab.superview() }) else {
        return;
    };
    let tabs: Vec<Retained<NSView>> = strip
        .subviews()
        .to_vec()
        .into_iter()
        .filter(|v| v.isKindOfClass(TabView::class()))
        .collect();
    let Some(index) = tabs.iter().position(|v| **v == *tab) else {
        return;
    };
    let frames: Vec<NSRect> = tabs.iter().map(|v| v.frame()).collect();
    let (home, width) = (frames[index].origin, frames[index].size.width);
    let (first, last) = (frames[0].origin.x, {
        let f = frames[frames.len() - 1];
        f.origin.x + f.size.width - width
    });
    let scroll = tab
        .enclosingScrollView()
        .and_then(|v| v.downcast::<TabScroll>().ok());
    let start = down.locationInWindow();
    let start_offset = scroll.as_ref().map_or(0., |view| view.offset());
    // Dragged this far above or below the strip, the tab tears off: let go
    // there, its project gets a window of its own at the pointer, as the
    // system's tab bar does.
    let mut torn = false;
    // Over another window's strip: let go there, the tab joins that window.
    let mut joining: Option<Retained<NSWindow>> = None;
    let glide = !motion_reduced();
    // The others in their order with a gap where the dragged tab would land.
    let settle = |target: usize, dragged: Option<f64>| {
        NSAnimationContext::beginGrouping();
        NSAnimationContext::currentContext().setDuration(if glide { 0.2 } else { 0. });
        let mut x = first;
        let mut slot = 0;
        for (i, view) in tabs.iter().enumerate() {
            if i == index {
                continue;
            }
            if slot == target {
                x += width + TAB_GAP;
            }
            let to = NSPoint::new(x, home.y);
            unsafe {
                let animator: Retained<NSView> = msg_send![&**view, animator];
                animator.setFrameOrigin(to);
            }
            x += frames[i].size.width + TAB_GAP;
            slot += 1;
        }
        // On the drop the dragged tab glides into the gap left for it.
        if dragged.is_none() {
            let mut x = first;
            let mut slot = 0;
            for (i, frame) in frames.iter().enumerate() {
                if i == index {
                    continue;
                }
                if slot == target {
                    break;
                }
                x += frame.size.width + TAB_GAP;
                slot += 1;
            }
            unsafe {
                let animator: Retained<NSView> = msg_send![&*tab, animator];
                animator.setFrameOrigin(NSPoint::new(x, home.y));
            }
        }
        NSAnimationContext::endGrouping();
    };
    let carry = |on: bool| {
        if let Some(cell) = tab.downcast_ref::<TabView>() {
            cell.ivars().lifted.set(on);
            cell.setNeedsDisplay(true);
        }
    };
    button.highlight(true);
    let mut target = index;
    let mut dragging = false;
    let mut cancelled = false;
    const SCROLL_INTERVAL: std::time::Duration = std::time::Duration::from_nanos(16_666_667);
    let mut next_scroll = None;
    let mut at = start;
    let inside = loop {
        let step = scroll
            .as_ref()
            .filter(|_| dragging && !torn && !cancelled)
            .map_or(0., |view| view.drag_step_at(at));
        let mut mask = NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
        if dragging {
            mask |= NSEventMask::RightMouseDown | NSEventMask::RightMouseUp;
        }
        let event = if step == 0. {
            next_scroll = None;
            window.nextEventMatchingMask(mask)
        } else {
            let now = std::time::Instant::now();
            let deadline = *next_scroll.get_or_insert(now + SCROLL_INTERVAL);
            let delay = deadline.saturating_duration_since(now).as_secs_f64();
            window.nextEventMatchingMask_untilDate_inMode_dequeue(
                mask,
                Some(&NSDate::dateWithTimeIntervalSinceNow(delay)),
                unsafe { NSEventTrackingRunLoopMode },
                true,
            )
        };
        if let Some(event) = event {
            if event.r#type() == NSEventType::RightMouseDown && !cancelled {
                cancelled = true;
                settle(index, None);
                carry(false);
                tab.setAlphaValue(1.);
                if let Some(layer) = tab.layer() {
                    layer.setZPosition(0.);
                }
                if let Some(scroll) = &scroll {
                    scroll.drag_scroll(start_offset - scroll.offset());
                }
            }
            if cancelled {
                if event.r#type() == NSEventType::LeftMouseUp {
                    break false;
                }
                continue;
            }
            if event.r#type() == NSEventType::RightMouseUp {
                continue;
            }
            at = event.locationInWindow();
            if event.r#type() == NSEventType::LeftMouseUp {
                let local = button.convertPoint_fromView(at, None);
                break button.mouse_inRect(local, button.bounds());
            }
        } else if next_scroll.is_none() {
            break false;
        }
        let now = std::time::Instant::now();
        if let Some(scroll) = &scroll
            && next_scroll.is_some_and(|deadline| now >= deadline)
        {
            scroll.drag_scroll(scroll.drag_step_at(at));
            next_scroll = Some(now + SCROLL_INTERVAL);
        }
        let by = at.x - start.x;
        let off = (at.y - start.y).abs() > TAB_TEAR && tabs.len() > 1;
        joining = ((at.y - start.y).abs() > TAB_TEAR || by.abs() > TAB_DRAG_SLOP)
            .then(|| strip_under(window.convertPointToScreen(at), &window))
            .flatten();
        let lifted = off || joining.is_some();
        if lifted != torn {
            torn = lifted;
            tab.setAlphaValue(if torn { 0.45 } else { 1. });
        }
        if !dragging {
            if by.abs() < TAB_DRAG_SLOP && !torn {
                continue;
            }
            dragging = true;
            button.highlight(false);
            // Above its neighbours while it travels, raised as the selected
            // tab is, with no separators in the strip.
            carry(true);
            tab.setWantsLayer(true);
            if let Some(layer) = tab.layer() {
                layer.setZPosition(1.);
            }
        }
        let scrolled = scroll
            .as_ref()
            .map_or(0., |view| view.offset() - start_offset);
        let x = (home.x + by + scrolled).clamp(first, last.max(first));
        tab.setFrameOrigin(NSPoint::new(x, home.y));
        // Tabs are as wide as their titles: it changes places with a
        // neighbour once the edge it leads with passes that tab's middle.
        let landing = frames
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                let middle = f.origin.x + f.size.width / 2.;
                (*i < index && middle <= x) || (*i > index && middle < x + width)
            })
            .count();
        if landing != target {
            target = landing;
            settle(target, Some(x));
        }
    };
    button.highlight(false);
    if cancelled {
        return;
    }
    if !dragging {
        if inside {
            unsafe {
                let _: bool =
                    msg_send![button, sendAction: button.action(), to: button.target().as_deref()];
            }
        }
        return;
    }
    if torn {
        // Off the strip: the tab's window leaves the group and stands where
        // the pointer let go, its title bar under the pointer; let go on
        // another window's strip, it joins that window's tabs.
        settle(index, None);
        carry(false);
        tab.setAlphaValue(1.);
        if let Some(layer) = tab.layer() {
            layer.setZPosition(0.);
        }
        let app = NSApplication::sharedApplication(window.mtm());
        if let (Some(into), Some(moved)) = (&joining, app.windowWithWindowNumber(button.tag()))
            && crate::tabs_mode()
        {
            add_tab(into, &moved);
            select_window_tab(&moved);
            return;
        }
        if tabs.len() < 2 {
            return;
        }
        if let Some(moved) = app.windowWithWindowNumber(button.tag()) {
            let at = NSEvent::mouseLocation();
            detach_tab(&moved);
            moved.setFrameTopLeftPoint(NSPoint::new(at.x - 80., at.y + 12.));
            gpui_macos::child_window::present(&moved, true);
        }
        return;
    }
    settle(target, None);
    carry(false);
    if let Some(layer) = tab.layer() {
        layer.setZPosition(0.);
    }
    if target != index {
        let app = NSApplication::sharedApplication(window.mtm());
        if let Some(moved) = app.windowWithWindowNumber(button.tag()) {
            move_tab(&moved, target as isize - index as isize);
        }
    }
}
/// Development builds: drags the tab of window `number` one place along
/// `strip`, as a pointer would: a press handed to the tab's own tracking,
/// then drags and a release posted to the app's event queue, where that
/// tracking reads them. Nothing touches the real pointer or the window's
/// order.
#[cfg(debug_assertions)]
fn review_drag(strip: &NSView, number: isize, right: bool, hold: f64, press: bool) {
    use objc2_foundation::{NSProcessInfo, NSRunLoop, NSRunLoopCommonModes, NSTimer};
    let strip = strip_document(strip);
    let tabs: Vec<Retained<NSView>> = strip
        .subviews()
        .to_vec()
        .into_iter()
        .filter(|v| v.isKindOfClass(TabView::class()))
        .collect();
    let button_of = |tab: &NSView| {
        tab.subviews()
            .to_vec()
            .into_iter()
            .find_map(|v| v.downcast::<TabButton>().ok())
    };
    let Some((index, button)) = tabs
        .iter()
        .enumerate()
        .find_map(|(i, tab)| button_of(tab).filter(|b| b.tag() == number).map(|b| (i, b)))
    else {
        return;
    };
    let neighbour = if right {
        tabs.get(index + 1)
    } else {
        index.checked_sub(1).and_then(|i| tabs.get(i))
    };
    // A press alone (no travel) needs no neighbour: it selects the tab.
    let (Some(neighbour), Some(window)) = (neighbour.or(tabs.get(index)), strip.window()) else {
        return;
    };
    let frame = tabs[index].frame();
    let from = strip.convertPoint_toView(
        NSPoint::new(
            frame.origin.x + frame.size.width / 2.,
            frame.size.height / 2.,
        ),
        None,
    );
    // Just past the neighbour's middle, where the two change places; a held
    // drag goes further, so the capture shows the tab lifted over the next.
    let past = if hold > 1. { 30. } else { 6. };
    let travel = (frame.size.width + neighbour.frame().size.width) / 2. + TAB_GAP + past;
    let travel = match (press, right) {
        (true, _) => 0.,
        (false, true) => travel,
        (false, false) => -travel,
    };
    let number = window.windowNumber();
    let event = move |kind: NSEventType, x: f64| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            NSPoint::new(x, from.y),
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            number,
            None,
            0,
            1,
            1.,
        )
        .expect("a pointer event")
    };
    // Timers in the common modes fire inside the tab's tracking loop too.
    let after = |delay: f64, run: Box<dyn Fn()>| {
        let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| run());
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(delay, false, &block) };
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
    };
    let app = NSApplication::sharedApplication(window.mtm());
    const STEPS: usize = 8;
    for step in 1..=if press { 0 } else { STEPS } {
        let (app, drag) = (
            app.clone(),
            event(
                NSEventType::LeftMouseDragged,
                from.x + travel * step as f64 / STEPS as f64,
            ),
        );
        after(
            0.2 + 0.06 * step as f64,
            Box::new(move || app.postEvent_atStart(&drag, false)),
        );
    }
    let up = event(NSEventType::LeftMouseUp, from.x + travel);
    after(
        0.2 + 0.06 * STEPS as f64 + hold,
        Box::new(move || app.postEvent_atStart(&up, false)),
    );
    let down = event(NSEventType::LeftMouseDown, from.x);
    after(0.05, Box::new(move || button.mouseDown(&down)));
}
/// Hides AppKit's own tab bar in `window`'s title bar. The project tabs are
/// drawn in the toolbar from the same tab group; the system's row under the
/// toolbar would show them a second time and push the editor down. The bar
/// is a title bar accessory AppKit adds once a second window joins, and may
/// add again when the group changes, so this runs whenever the tabs are
/// synced. Hiding the accessory's controller also gives its height back.
/// Posted to a window brought forward in its tab group by one of our tabs.
const TAB_SHOWN: &str = "PMShellTabShown";
/// Brings `window` forward in its tab group and tells it so. A window shown
/// this way while the app is inactive gets no activation, so nothing else
/// makes it hide AppKit's tab row or draw its own strip for the new state.
pub fn show_in_tab_group(window: &NSWindow) {
    if gpui_macos::child_window::app_hidden() {
        let window = objc2::rc::Weak::from(window);
        gpui_macos::child_window::when_shown(move || {
            if let Some(window) = window.load() {
                show_in_tab_group(&window);
            }
        });
        return;
    }
    unsafe {
        let group: *mut AnyObject = msg_send![window, tabGroup];
        if group.is_null() {
            return;
        }
        let _: () = msg_send![group, setSelectedWindow: window];
        objc2_foundation::NSNotificationCenter::defaultCenter()
            .postNotificationName_object(&NSString::from_str(TAB_SHOWN), Some(window));
    }
}
fn hide_system_tab_bar(window: &NSWindow) {
    fn tab_bar(view: &NSView) -> Option<Retained<NSView>> {
        if view.class().name().to_bytes() == b"NSTabBar" {
            return Some(unsafe { Retained::retain(view as *const _ as *mut NSView).unwrap() });
        }
        view.subviews().to_vec().iter().find_map(|v| tab_bar(v))
    }
    let Some(frame) = window.contentView().and_then(|c| unsafe { c.superview() }) else {
        return;
    };
    let Some(bar) = tab_bar(&frame) else {
        return;
    };
    // The accessory's controller is the next responder of its view.
    let mut view = Some(bar);
    while let Some(v) = view {
        if let Some(controller) = unsafe { v.nextResponder() }
            .and_then(|r| r.downcast::<NSTitlebarAccessoryViewController>().ok())
        {
            if !controller.isHidden() {
                controller.setHidden(true);
            }
            return;
        }
        view = unsafe { v.superview() };
    }
}
/// The windows of `window`'s tab group, in tab order (itself when alone).
fn tab_windows(window: &NSWindow) -> Vec<Retained<NSWindow>> {
    window
        .tabbedWindows()
        .map(|t| t.to_vec())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| {
            vec![unsafe { Retained::retain(window as *const _ as *mut NSWindow).unwrap() }]
        })
}
/// Shows the tab `by` places after `window`'s in its group (wrapping). The
/// group's own selection, not AppKit's Show Next Tab, which does nothing for
/// windows that never tab on their own (`editor_window_tabbing`).
fn select_tab(window: &NSWindow, by: isize) {
    let group = tab_windows(window);
    let Some(at) = group
        .iter()
        .position(|w| w.windowNumber() == window.windowNumber())
    else {
        return;
    };
    let count = group.len() as isize;
    if count < 2 {
        return;
    }
    let next = &group[((at as isize + by).rem_euclid(count)) as usize];
    if gpui_macos::child_window::app_hidden() {
        return;
    }
    unsafe {
        let tab_group: *mut AnyObject = msg_send![window, tabGroup];
        if !tab_group.is_null() {
            let _: () = msg_send![tab_group, setSelectedWindow: &**next];
        }
    }
    gpui_macos::child_window::present(next, true);
}
/// Asks `window` to close on the next turn of the run loop, as its close
/// button does. Never `performClose` directly: inside a GPUI update the
/// should-close handler cannot run, so the window would close without its
/// save question and GPUI's close callback would abort the app.
pub fn request_close(window: &NSWindow) {
    unsafe {
        let _: () = msg_send![
            window,
            performSelector: sel!(performClose:),
            withObject: std::ptr::null::<AnyObject>(),
            afterDelay: 0.0f64
        ];
    }
}
/// Moves `window` `by` places along its tab group and keeps it selected.
/// A page cell's tag: its place among its window's pages, or (negative) the
/// window it belongs to and that place, when it is another tab's page.
fn page_tag(number: isize, index: usize, own: bool) -> isize {
    if own {
        index as isize
    } else {
        -(number * 32 + index as isize) - 1
    }
}
/// The window and place of another tab's page cell (`page_tag`).
fn foreign_page(tag: isize) -> Option<(isize, usize)> {
    (tag < 0).then(|| {
        let v = -tag - 1;
        (v / 32, (v % 32) as usize)
    })
}
/// A command to the editor window `number` (its own command queue).
fn route(number: isize, name: String) -> bool {
    ROUTES.with(|r| {
        if let Some(tx) = r.borrow().get(&number) {
            let _ = tx.try_send(Command {
                name,
                args: vec![],
                token: None,
            });
            true
        } else {
            false
        }
    })
}
/// After a relaunch: the window with session id `id` (the one that was in
/// front) comes forward, its tab the one its group shows.
/// The session id of the editor window in front (the key window, or the tab
/// its group shows), if an editor window is key.
pub fn front_window_id() -> Option<u64> {
    let mtm = MainThreadMarker::new()?;
    let key = NSApplication::sharedApplication(mtm).keyWindow()?;
    WINDOW_IDS.with(|m| m.borrow().get(&key.windowNumber()).copied())
}
/// The session ids of the editor windows open now.
pub fn live_window_ids() -> Vec<u64> {
    WINDOW_IDS.with(|m| m.borrow().values().copied().filter(|id| *id != 0).collect())
}
/// The restored session's front window (its id), while its project has
/// yet to show its first frame: the other restored windows open theirs
/// after it, so the one a person sees opens alone (PM-384). 0: none.
static FRONT_RESTORING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Whether the person can see `window`'s content: on screen, not
/// minimized, and the selected tab of its group (a tab behind another
/// reports itself visible).
pub fn window_shown(window: &NSWindow) -> bool {
    window.isVisible()
        && !window.isMiniaturized()
        && window
            .tabGroup()
            .and_then(|group| group.selectedWindow())
            .is_none_or(|selected| std::ptr::eq(&*selected, window))
}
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
/// The editor window with session id `id`.
fn session_window(id: u64) -> Option<Retained<NSWindow>> {
    let number = WINDOW_IDS.with(|m| m.borrow().iter().find(|(_, v)| **v == id).map(|(n, _)| *n))?;
    let mtm = MainThreadMarker::new()?;
    NSApplication::sharedApplication(mtm).windowWithWindowNumber(number)
}
/// Records a restored window's place in its group's strip, before it joins.
pub fn restore_tab_index(window: &NSWindow, index: usize) {
    RESTORE_TAB_INDEX.with(|m| m.borrow_mut().insert(window.windowNumber(), index));
}
/// Where a restored tab with place `index` goes among a group's tabs, whose
/// places are `existing` in strip order: after every one placed before it.
/// None (it joins at the end) when a tab there was not restored.
fn tab_insert_index(existing: &[Option<usize>], index: usize) -> Option<usize> {
    let places: Option<Vec<usize>> = existing.iter().copied().collect();
    Some(places?.iter().filter(|place| **place < index).count())
}
/// Puts a launch-restored tab into its group without a separate activation.
pub(crate) fn join_restored_tab(leader: u64, member: u64) {
    if let (Some(leader), Some(member)) = (session_window(leader), session_window(member)) {
        add_tab(&leader, &member);
    }
}
pub fn bring_session_window(id: u64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = session_window(id) else {
        return;
    };
    if app.isActive() {
        select_window_tab(&window);
        return;
    }
    // Launched in the background: `present` would send it to the back.
    select_in_background(&window);
}
/// Brings `window`'s tab forward in its group.
fn select_window_tab(window: &NSWindow) {
    if gpui_macos::child_window::app_hidden() {
        let window = objc2::rc::Weak::from(window);
        gpui_macos::child_window::when_shown(move || {
            if let Some(window) = window.load() {
                select_window_tab(&window);
            }
        });
        return;
    }
    // Through the group's selection that tells the window it is shown, so its
    // strip highlights the tab its title names (PM-427).
    show_in_tab_group(window);
    gpui_macos::child_window::present(window, true);
}
/// Whether another tab's different title starts and ends as `title` does, so
/// cutting both in the middle would show the same text.
fn alike_ends(title: &str, tabs: &[Tab]) -> bool {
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
fn tab_label(tab: &Tab, tabs: &[Tab]) -> (String, bool) {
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
thread_local! {
    /// Windows whose tab carries the attention mark ([`Host::set_attention`]).
    static ATTENTION: RefCell<std::collections::HashSet<isize>> = RefCell::new(Default::default());
}
fn needs_attention(window: isize) -> bool {
    ATTENTION.with(|a| a.borrow().contains(&window))
}
/// The tabs that carry the attention mark now, in strip order.
fn attention_marks(tabs: &[Tab]) -> Vec<isize> {
    tabs.iter()
        .map(|t| t.window)
        .filter(|w| needs_attention(*w))
        .collect()
}
/// A tab's tooltip: its whole name, and where the project is: its file's
/// full path, or the library.
fn tab_tooltip(tab: &Tab) -> String {
    match &tab.file {
        Some(file) => format!("{}\n{file}", tab.title),
        None => format!("{}\nLibrary", tab.title),
    }
}
/// The first items of a tab's menu: where the project is, and Rename.
fn tab_place_items(file: bool) -> Vec<(&'static str, objc2::runtime::Sel)> {
    if file {
        vec![
            ("Show in Finder", sel!(revealTab:)),
            ("Copy Path", sel!(copyTabPath:)),
            ("Rename…", sel!(renameTab:)),
        ]
    } else {
        vec![("Show in Home", sel!(revealTab:)), ("Rename…", sel!(renameTab:))]
    }
}
fn distinct_title(title: &str, tabs: &[Tab]) -> Option<String> {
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
/// Takes `window` out of its tab group into a window of its own (Move Tab to
/// New Window, a tab torn off the strip, Separate Windows chosen). The
/// group's own removal: AppKit's Move Tab to New Window does nothing for
/// windows that never tab on their own (`editor_window_tabbing`).
fn detach_tab(window: &NSWindow) {
    if tab_windows(window).len() < 2 {
        return;
    }
    unsafe {
        let group: *mut AnyObject = msg_send![window, tabGroup];
        if !group.is_null() {
            let _: () = msg_send![group, removeWindow: window];
        }
    }
    gpui_macos::child_window::present(window, false);
}
fn move_tab(window: &NSWindow, by: isize) {
    let windows = tab_windows(window);
    let Some(at) = windows
        .iter()
        .position(|w| w.windowNumber() == window.windowNumber())
    else {
        return;
    };
    let to = at as isize + by;
    if to < 0 || to >= windows.len() as isize {
        return;
    }
    unsafe {
        let group: *mut AnyObject = msg_send![window, tabGroup];
        if group.is_null() {
            return;
        }
        let _: () = msg_send![group, removeWindow: window];
        let _: () = msg_send![group, insertWindow: window, atIndex: to];
        let _: () = msg_send![group, setSelectedWindow: window];
    }
    hide_system_tab_bar(window);
    // Every tab's place (and the group's first tab) changed: the session
    // records the order a relaunch puts them back in.
    for tab in tab_windows(window) {
        route(tab.windowNumber(), "persistSession".into());
    }
}
/// The tab spec shared with panel stacks (`pm_design::tab`), in AppKit's units.
/// Widest a project tab grows; its title truncates in the middle.
const TAB_MAX: f64 = pm_design::tab::MAX as f64;
/// How far above or below the strip a dragged tab tears off into a window.
const TAB_TEAR: f64 = 36.;
/// How far down from a window's top edge its tab strip takes a dropped tab:
/// the toolbar's height.
const STRIP_REACH: f64 = 52.;
/// Narrowest a long title's tab gets: enough of a name to tell projects apart.
const TAB_MIN: f64 = pm_design::tab::MIN as f64;
/// Between the strip's cells.
const TAB_GAP: f64 = pm_design::tab::GAP as f64;
/// A cell's corner, concentric with the toolbar's glass.
const TAB_RADIUS: f64 = 8.;
/// A title stands this far inside each end of its tab.
const TAB_PAD: f64 = pm_design::tab::PAD as f64;
/// The narrowest a storyboard's name field gets while it is renamed.
const RENAME_MIN: f64 = 200.;
/// An edited project's dot before its title, and the space after the dot.
const TAB_DOT: f64 = 6.;
const TAB_DOT_GAP: f64 = 6.;
/// A tab's kind glyph before its title (`TabKind`), and the space after it.
const TAB_KIND: f64 = 13.;
const TAB_KIND_GAP: f64 = 5.;
/// The close button: its side, how far it stands from the tab's trailing
/// end, and how much of the title fades out before it.
const TAB_CLOSE: f64 = pm_design::tab::CLOSE as f64;
const TAB_CLOSE_PAD: f64 = pm_design::tab::CLOSE_PAD as f64;
const TAB_FADE: f64 = pm_design::tab::FADE as f64;
/// Where the strip starts before the toolbar has laid it out (after the
/// window buttons), the tools' width before they exist, and the clear space
/// kept between the strip and the tools.
const TAB_LEADING: f64 = 92.;
/// The bar's trailing controls while a storyboard shows (Create Project and
/// Settings): a strip floating in the middle keeps as clear of them as of
/// the window buttons.
const TAB_TRAILING: f64 = 240.;
const TAB_TOOLS: f64 =
    TOOL_SEGMENT * STOCK_TOOLS as f64 + SEGMENT_MENU_INDICATOR * VARIANT_SEGMENTS.len() as f64;
const TAB_CLEAR: f64 = 16.;
/// How far the pointer travels on a tab before it is a drag, not a click.
const TAB_DRAG_SLOP: f64 = 4.;
struct ToolbarState {
    target: Retained<Target>,
    tokens: Tokens,
    /// The project strip (Home, the window's tab group, New Project), in
    /// the leading area.
    tabs: Retained<NSView>,
    tabs_width: Retained<NSLayoutConstraint>,
    /// Home's cell, the strip's first.
    home: Retained<TabView>,
    items: RefCell<std::collections::HashMap<String, Retained<NSToolbarItem>>>,
    baselines: RefCell<std::collections::HashMap<String, ToolbarAppearance>>,
    mods: RefCell<Vec<ExtensionToolbarMod>>,
    /// The Tools item's two views: the tool segments and the vector group.
    /// The item shows one at a time as its own view: AppKit sizes a
    /// segmented control that is a toolbar item's view to the toolbar's glass
    /// pill, and one nested in a stack at its smaller intrinsic height.
    tool_groups: RefCell<Option<(Retained<SegmentedControl>, Retained<NSStackView>)>>,
    select_menu: RefCell<Option<Retained<NSMenu>>>,
    shape_menu: RefCell<Option<Retained<NSMenu>>>,
    /// The Select and Shape variant menus, kept for a segment rebuild.
    variant_menus: RefCell<Vec<(isize, Retained<NSMenu>)>>,
    flat_tools: RefCell<Option<Retained<PMFlatToolsView>>>,
    flat_items: RefCell<HashMap<String, Retained<PMFlatToolbarButton>>>,
    add_menu: RefCell<Option<Retained<NSMenu>>>,
    tasks_menu: RefCell<Option<Retained<NSMenu>>>,
    stock_menu_items: RefCell<HashMap<String, Retained<NSToolbarItem>>>,
    flat_menu_items: RefCell<HashMap<String, Retained<NSToolbarItem>>>,
    control_styles: RefCell<ControlStyleRegistry>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind=MainThreadOnly]
    #[name = "PMShellToolbarDelegate"]
    #[ivars=ToolbarState]
    struct ToolbarDelegate;
    unsafe impl NSObjectProtocol for ToolbarDelegate {}
    unsafe impl NSToolbarDelegate for ToolbarDelegate {
        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn defaults(&self, _: &NSToolbar) -> Retained<NSArray<NSString>> {
            toolbar_ids()
        }
        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed(&self, _: &NSToolbar) -> Retained<NSArray<NSString>> {
            let mut ids = toolbar_ids().to_vec();
            ids.extend(EXT_TOOLBAR_ZONES.map(|(id, _)| NSString::from_str(id)));
            if let Some(decl) = self.ivars().target.ivars().toolbar_declaration.borrow().as_ref() {
                ids.extend(decl.iter().filter(|item| toolbar_source::custom(item))
                    .map(|item| NSString::from_str(toolbar_source::native_id(item))));
            }
            NSArray::from_retained_slice(&ids)
        }
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item(&self, _: &NSToolbar, id: &NSString, _: bool) -> Option<Retained<NSToolbarItem>> {
            self.make_cached(id)
        }
    }
);
/// The toolbar's items in order. Home and the tabs lead; the tools and Add
/// stand in the middle between two flexible spaces; the task pill (only
/// while a task runs), Agent, Export, a space, then Panels and Settings
/// trail. Home is the strip's first cell, not an item of its own. A space
/// keeps the pill its own capsule (side by side, the system joins two
/// items' glass into one); while the pill is hidden the flexible space
/// before it takes that room, so nothing else moves.
const TOOLBAR_ORDER: [&str; 12] = [
    "title",
    FLEXIBLE,
    "tools",
    "add",
    FLEXIBLE,
    "tasks",
    SPACE,
    "agent",
    "export",
    SPACE,
    "panelLibrary",
    "settings",
];
const EXT_TOOLBAR_ZONES: [(&str, &str); 4] = [
    ("extToolbarLeading", "leading"),
    ("extToolbarCenter", "center"),
    ("extToolbar", "after-add"),
    ("extToolbarTrailing", "trailing"),
];
const FLEXIBLE: &str = "\u{0}flexible";
const SPACE: &str = "\u{0}space";
fn toolbar_ids() -> Retained<NSArray<NSString>> {
    let v: Vec<_> = TOOLBAR_ORDER
        .iter()
        .map(|s| match *s {
            FLEXIBLE => {
                NSString::from_str(&unsafe { NSToolbarFlexibleSpaceItemIdentifier }.to_string())
            }
            SPACE => NSString::from_str(&unsafe { NSToolbarSpaceItemIdentifier }.to_string()),
            name => NSString::from_str(name),
        })
        .collect();
    NSArray::from_retained_slice(&v)
}
fn symbol(s: &str, label: &str) -> Retained<NSImage> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(s),
        Some(&NSString::from_str(label)),
    )
    .expect("SF Symbol")
}
/// A vendored glyph (`crate::icons`) as a template image `points` square, so
/// AppKit tints it as it tints a symbol (drawn at 3x: crisp on any display).
pub(crate) fn glyph_image(glyph: crate::icons::Glyph, points: f64, label: &str) -> Option<Retained<NSImage>> {
    use objc2::AnyThread;
    let side = (points * 3.).ceil().max(1.) as u32;
    let rep = unsafe {
        objc2_app_kit::NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            objc2_app_kit::NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            side as isize,
            side as isize,
            8,
            4,
            true,
            false,
            objc2_app_kit::NSDeviceRGBColorSpace,
            side as isize * 4,
            32,
        )?
    };
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    let pixels = unsafe { std::slice::from_raw_parts_mut(data, (side * side * 4) as usize) };
    if glyph.full_color {
        let rgba = crate::icons::rgba(glyph, side, 0.)?;
        pixels.copy_from_slice(&rgba);
    } else {
        let coverage = crate::icons::coverage(glyph, side)?;
        // Black at the glyph's coverage, premultiplied: a template takes its
        // shape. A mark with its own colour is drawn in it and never tinted.
        let [r, g, b] = glyph.color.map_or([0; 3], |c| [(c >> 16) as u8, (c >> 8) as u8, c as u8]);
        let premultiply = |c: u8, a: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
        for (p, a) in pixels.chunks_exact_mut(4).zip(coverage) {
            p.copy_from_slice(&[premultiply(r, a), premultiply(g, a), premultiply(b, a), a]);
        }
    }
    let size = NSSize::new(points, points);
    rep.setSize(size);
    let image = NSImage::initWithSize(NSImage::alloc(), size);
    image.addRepresentation(&rep);
    image.setTemplate(!glyph.full_color && glyph.color.is_none());
    image.setAccessibilityDescription(Some(&NSString::from_str(label)));
    Some(image)
}
/// A toolbar glyph: every item draws its symbol at `metrics.symbol_toolbar`
/// in one weight, whichever control hosts it.
/// A menu row's glyph: the vendored one where it stands for `s`, at the size
/// AppKit gives a symbol in a menu, else the symbol.
fn menu_symbol(s: &str, label: &str) -> Retained<NSImage> {
    crate::icons::glyph(s)
        .and_then(|g| glyph_image(g, 16., label))
        .unwrap_or_else(|| symbol(s, label))
}
/// A toolbar item draws an SF Symbol of the toolbar's point size with about
/// 18 pt of ink (measured at 14 pt: hand, zoom, gear, sparkles); a filled
/// vendored glyph reads as large at about 16 pt, so its square is this much
/// larger. A glyph matched to its SF Symbol on its own (Home) keeps its size.
const TOOLBAR_GLYPH: f64 = 1.4;
/// Export uses a smaller semibold SF Symbol to match the vendored glyphs.
/// The filled version closes into a block on the accent button at 1x.
const SF_AMONG_GLYPHS: f64 = 12.5;
pub(crate) fn toolbar_symbol(s: &str, label: &str, t: &Tokens) -> Retained<NSImage> {
    if let Some(glyph) = crate::icons::glyph(s) {
        let points = t.metrics.symbol_toolbar as f64;
        let points = if glyph.size == 1. { points * TOOLBAR_GLYPH } else { points };
        if let Some(image) = glyph_image(glyph, points, label) {
            return image;
        }
    }
    let image = symbol(s, label);
    let (points, weight) = match s {
        "square.and.arrow.up" => (SF_AMONG_GLYPHS, unsafe { objc2_app_kit::NSFontWeightSemibold }),
        _ => (t.metrics.symbol_toolbar as f64, unsafe { objc2_app_kit::NSFontWeightRegular }),
    };
    let config =
        objc2_app_kit::NSImageSymbolConfiguration::configurationWithPointSize_weight(points, weight);
    image.imageWithSymbolConfiguration(&config).unwrap_or(image)
}
/// The export activity shown in the toolbar. An absent activity means idle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportActivity {
    pub percent: Option<u8>,
    pub count: usize,
}

impl ExportActivity {
    fn title(self) -> String {
        match (self.percent, self.count) {
            (Some(percent), _) => format!("Exporting {percent}%"),
            (None, count) if count > 1 => format!("Exporting ({count})…"),
            (None, _) => "Exporting…".into(),
        }
    }

    fn tooltip(self) -> String {
        let progress = match self.percent {
            Some(percent) => format!("Exporting · {percent}%"),
            None => "Exporting…".into(),
        };
        let count = if self.count > 1 {
            format!(" · {} exports", self.count)
        } else {
            String::new()
        };
        format!("{progress}{count} — Click to view Export")
    }
}

#[test]
fn export_toolbar_formats_activity() {
    let preparing = ExportActivity { percent: None, count: 1 };
    assert_eq!(preparing.title(), "Exporting…");
    assert_eq!(preparing.tooltip(), "Exporting… — Click to view Export");

    let multiple = ExportActivity { count: 2, ..preparing };
    assert_eq!(multiple.title(), "Exporting (2)…");
    let rendering = ExportActivity { percent: Some(42), ..multiple };
    assert_eq!(rendering.title(), "Exporting 42%");
    assert_eq!(rendering.tooltip(), "Exporting · 42% · 2 exports — Click to view Export");
}

fn export_progress_image(percent: Option<u8>) -> Retained<NSImage> {
    let draw = block2::RcBlock::new(move |rect: NSRect| -> objc2::runtime::Bool {
        let center = NSPoint::new(
            rect.origin.x + rect.size.width / 2.,
            rect.origin.y + rect.size.height / 2.,
        );
        let radius = 6.;
        let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(center.x - radius, center.y - radius),
            NSSize::new(radius * 2., radius * 2.),
        ));
        let ink = NSColor::whiteColor();
        ring.setLineWidth(1.75);
        ink.colorWithAlphaComponent(0.28).setStroke();
        ring.stroke();
        let sweep = percent.map_or(270., |p| f64::from(p.min(100)) * 3.6);
        ink.setStroke();
        if sweep >= 360. {
            ring.stroke();
        } else if sweep > 0. {
            let arc = NSBezierPath::bezierPath();
            arc.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
                center, radius, 90., 90. - sweep, true,
            );
            arc.setLineWidth(1.75);
            arc.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
            arc.stroke();
        }
        objc2::runtime::Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(16., 16.), false, &draw);
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(objc2_foundation::ns_string!("Export progress")));
    image
}

fn update_shape_menu(menu: &NSMenu, variant: &str) {
    for entry in menu.itemArray().to_vec() {
        let on = entry
            .representedObject()
            .and_then(|o| o.downcast::<NSString>().ok())
            .is_some_and(|id| id.to_string() == variant);
        entry.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    }
}

fn show_shape_at(control: &SegmentedControl, segment: isize, variant: &str) {
    let Some((_, label, _)) = SHAPES.iter().find(|(v, _, _)| *v == variant) else {
        return;
    };
    if let Some(menu) = control.menuForSegment(segment) {
        update_shape_menu(&menu, variant);
    }
    let title = format!("Shape: {label} (Q)");
    control.setToolTip_forSegment(Some(&NSString::from_str(&title)), segment);
}

/// Checks the Shape variant in the Shape segment's menu. The segment keeps
/// the generic shapes symbol whatever the shape (the check names it), so its
/// symbol and highlight never change when a shape is chosen.
fn show_shape(control: &SegmentedControl, variant: &str) {
    let Some(segment) = tool_segment(control, SHAPE_SEGMENT) else {
        return;
    };
    show_shape_at(control, segment, variant);
}

/// The Tools item's geometry as AppKit lays it out in a unified toolbar
/// (`tests/toolbar_tools.rs` pins it to the stable look).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct ToolsGeometry {
    /// The item's own view is the tool segments (not a container): AppKit
    /// then sizes them, and the selection, to the toolbar's glass pill.
    pub segments_are_item_view: bool,
    pub segment_widths: Vec<f64>,
    pub menu_segments: Vec<bool>,
    pub control_size: (f64, f64),
    pub border_shape_capsule: bool,
    /// The Shape segment's symbol is the same image after choosing each shape.
    pub shape_symbol_fixed: bool,
}

/// Builds the Tools item as a window builds it, in a unified toolbar on an
/// off-screen window (main thread only), and reads its geometry.
#[doc(hidden)]
pub fn tools_geometry(mtm: MainThreadMarker) -> ToolsGeometry {
    let tokens = crate::scale().clone();
    let target = Target::new(mtm, vec![], None);
    let delegate = ToolbarDelegate::new(mtm, target, tokens);
    let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("pm.tools.probe"));
    toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(1440., 900.)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setToolbar(Some(&toolbar));
    window.orderBack(None);
    if let Some(view) = window.contentView() {
        view.layoutSubtreeIfNeeded();
    }
    let (control, _) = delegate.ivars().tool_groups.borrow().clone().expect("Tools item");
    let item = toolbar.items().to_vec().into_iter()
        .find(|i| i.itemIdentifier().to_string() == "tools").expect("Tools item");
    let segments_are_item_view = item.view().is_some_and(|v| std::ptr::eq(&*v, &**control as &NSView));
    let count = control.segmentCount();
    let before = control.imageForSegment(SHAPE_SEGMENT);
    let shape_symbol_fixed = SHAPES.iter().all(|(variant, ..)| {
        show_shape(&control, variant);
        let now = control.imageForSegment(SHAPE_SEGMENT);
        matches!((&before, &now), (Some(a), Some(b)) if std::ptr::eq(&**a, &**b))
    });
    let border_shape_capsule = control.borderShape() == NSControlBorderShape::Capsule;
    let frame = control.frame();
    let geometry = ToolsGeometry {
        segments_are_item_view,
        segment_widths: (0..count).map(|i| control.widthForSegment(i)).collect(),
        menu_segments: (0..count).map(|i| control.showsMenuIndicatorForSegment(i)).collect(),
        control_size: (frame.size.width, frame.size.height),
        border_shape_capsule,
        shape_symbol_fixed,
    };
    window.close();
    geometry
}

struct FlatToolbarButtonState {
    style: RefCell<ResolvedControlStyle>,
    tokens: RefCell<Tokens>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    is_accent: Cell<bool>,
    externally_disabled: Cell<bool>,
    toggles_on_click: Cell<bool>,
    has_chevron: Cell<bool>,
    center_chevron: Cell<bool>,
    fixed_width: Cell<f64>,
    desired_size: Cell<NSSize>,
    variant_menu: RefCell<Option<Retained<NSMenu>>>,
    click_menu: RefCell<Option<Retained<NSMenu>>>,
    icon_view: Retained<NSImageView>,
    label_field: Retained<NSTextField>,
    chevron: RefCell<Option<Retained<NSImageView>>>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMFlatToolbarButton"]
    #[ivars = FlatToolbarButtonState]
    struct PMFlatToolbarButton;

    impl PMFlatToolbarButton {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            // Rendered exclusively through crisp Retina subviews (`icon_view`,
            // `label_field`, `chevron`) and our CALayer background/border so
            // borderless AppKit NSButtonCell never draws blurry or unpadded art.
        }

        #[unsafe(method(setImage:))]
        fn set_image_override(&self, image: Option<&NSImage>) {
            unsafe {
                let _: () = msg_send![super(self), setImage: image];
            }
            self.ivars().icon_view.setImage(image);
            self.update_metrics();
            self.paint_layer();
        }

        #[unsafe(method(setTitle:))]
        fn set_title_override(&self, title: &NSString) {
            unsafe {
                let _: () = msg_send![super(self), setTitle: title];
            }
            self.ivars().label_field.setStringValue(title);
            self.update_metrics();
            self.paint_layer();
        }

        #[unsafe(method(setImagePosition:))]
        fn set_image_position_override(&self, pos: NSCellImagePosition) {
            unsafe {
                let _: () = msg_send![super(self), setImagePosition: pos];
            }
            self.update_metrics();
            self.paint_layer();
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            unsafe {
                let _: () = msg_send![super(self), layout];
            }
            self.layout_subviews();
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            self.ivars().desired_size.get()
        }

        /// Its frame is what it paints. NSButton's bezel insets would have
        /// Auto Layout grow the frame around a 28pt alignment rect, and the
        /// fill with it: a tall box beside the bar's other buttons.
        #[unsafe(method(alignmentRectInsets))]
        fn alignment_rect_insets(&self) -> NSEdgeInsets {
            NSEdgeInsets { top: 0., left: 0., bottom: 0., right: 0. }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            for area in self.trackingAreas().to_vec() {
                self.removeTrackingArea(&area);
            }
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    <NSTrackingArea as objc2::AllocAnyThread>::alloc(),
                    self.bounds(),
                    NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::ActiveAlways
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.ivars().hovered.set(true);
            self.paint_layer();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.ivars().hovered.set(false);
            self.paint_layer();
        }

        #[unsafe(method(highlight:))]
        fn highlight(&self, highlighted: objc2::runtime::Bool) {
            unsafe {
                let _: () = msg_send![super(self), highlight: highlighted];
            }
            self.ivars().pressed.set(highlighted.as_bool());
            self.paint_layer();
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if !self.isEnabled() {
                return;
            }
            if let Some(menu) = self.ivars().variant_menu.borrow().clone() {
                self.pop_menu(&menu);
                return;
            }
            unsafe {
                let _: () = msg_send![super(self), rightMouseDown: event];
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if !self.isEnabled() {
                return;
            }
            if let Some(menu) = self.ivars().click_menu.borrow().clone() {
                self.ivars().pressed.set(true);
                self.paint_layer();
                self.pop_menu(&menu);
                self.ivars().pressed.set(false);
                self.paint_layer();
                return;
            }
            let variant_menu = self.ivars().variant_menu.borrow().clone();
            if let Some(menu) = &variant_menu {
                if event.modifierFlags().contains(NSEventModifierFlags::Control) {
                    self.pop_menu(menu);
                    return;
                }
            }
            let Some(window) = self.window() else {
                return;
            };
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let on_chevron = self.ivars().has_chevron.get()
                && at.x >= (self.bounds().size.width - SEGMENT_MENU_INDICATOR - 4.0);
            let show_on_click =
                variant_menu.is_some() && (on_chevron || self.ivars().selected.get());
            self.ivars().pressed.set(true);
            self.paint_layer();
            let mask = NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
            let deadline = if variant_menu.is_some() && !show_on_click {
                NSDate::dateWithTimeIntervalSinceNow(0.45)
            } else {
                NSDate::distantFuture()
            };
            let mut timed_out = true;
            while let Some(next) = window.nextEventMatchingMask_untilDate_inMode_dequeue(
                mask,
                Some(&deadline),
                unsafe { NSEventTrackingRunLoopMode },
                true,
            ) {
                let pt = self.convertPoint_fromView(next.locationInWindow(), None);
                let inside = self.mouse_inRect(pt, self.bounds());
                if next.r#type() == NSEventType::LeftMouseUp {
                    timed_out = false;
                    self.ivars().pressed.set(false);
                    self.ivars().hovered.set(inside);
                    if inside && self.isEnabled() {
                        if show_on_click && let Some(menu) = &variant_menu {
                            self.paint_layer();
                            self.pop_menu(menu);
                            return;
                        }
                        if self.ivars().toggles_on_click.get() {
                            self.ivars().selected.set(!self.ivars().selected.get());
                        }
                        self.paint_layer();
                        unsafe {
                            self.sendAction_to(self.action(), self.target().as_deref());
                        }
                    } else {
                        self.paint_layer();
                    }
                    return;
                }
                self.ivars().hovered.set(inside);
                self.ivars().pressed.set(inside);
                self.paint_layer();
            }
            if timed_out && self.ivars().pressed.get() && let Some(menu) = variant_menu {
                self.ivars().pressed.set(false);
                self.paint_layer();
                self.pop_menu(&menu);
            } else {
                self.ivars().pressed.set(false);
                self.paint_layer();
            }
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.paint_layer();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.paint_layer();
        }
    }
);

fn appkit_font_weight(weight: f32) -> NSFontWeight {
    unsafe {
        if weight >= 700.0 {
            NSFontWeightBold
        } else if weight >= 600.0 {
            NSFontWeightSemibold
        } else if weight >= 500.0 {
            NSFontWeightMedium
        } else if weight <= 300.0 {
            NSFontWeightLight
        } else {
            NSFontWeightRegular
        }
    }
}

impl PMFlatToolbarButton {
    fn new(
        mtm: MainThreadMarker,
        tokens: &Tokens,
        style: &ResolvedControlStyle,
    ) -> Retained<Self> {
        let height = f64::from(style.height.unwrap_or(tokens.metrics.control))
            .round()
            .max(26.0);
        let icon_view = NSImageView::new(mtm);
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        icon_view.setAccessibilityElement(false);
        let label_field = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label_field.setDrawsBackground(false);
        label_field.setBordered(false);
        label_field.setEditable(false);
        label_field.setSelectable(false);
        label_field.setMaximumNumberOfLines(1);
        label_field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        label_field.setAccessibilityElement(false);

        let btn: Retained<Self> = unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(FlatToolbarButtonState {
                    style: RefCell::new(style.clone()),
                    tokens: RefCell::new(tokens.clone()),
                    selected: Cell::new(false),
                    hovered: Cell::new(false),
                    pressed: Cell::new(false),
                    is_accent: Cell::new(false),
                    externally_disabled: Cell::new(false),
                    toggles_on_click: Cell::new(false),
                    has_chevron: Cell::new(false),
                    center_chevron: Cell::new(false),
                    fixed_width: Cell::new(0.0),
                    desired_size: Cell::new(NSSize::new(height, height)),
                    variant_menu: RefCell::new(None),
                    click_menu: RefCell::new(None),
                    icon_view: icon_view.clone(),
                    label_field: label_field.clone(),
                    chevron: RefCell::new(None),
                })),
                initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(height, height))
            ]
        };
        btn.setBordered(false);
        btn.setButtonType(NSButtonType::MomentaryChange);
        btn.setFocusRingType(NSFocusRingType::Default);
        btn.setWantsLayer(true);
        btn.setControlSize(NSControlSize::Regular);
        btn.setImageScaling(NSImageScaling::ScaleNone);
        btn.setImagePosition(NSCellImagePosition::ImageOnly);
        btn.addSubview(&icon_view);
        btn.addSubview(&label_field);
        btn.setTitle(&NSString::from_str(""));
        btn.update_metrics();
        btn.paint_layer();
        btn
    }

    fn pop_menu(&self, menu: &NSMenu) {
        let y = if self.isFlipped() {
            self.bounds().size.height + 2.0
        } else {
            -2.0
        };
        OPEN_MENU.with(|m| *m.borrow_mut() = Some(objc2::Message::retain(menu)));
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, y), Some(self));
        OPEN_MENU.with(|m| m.borrow_mut().take());
    }

    fn set_selected(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            self.setAccessibilitySelected(selected);
            self.paint_layer();
        }
    }

    fn set_externally_disabled(&self, disabled: bool) {
        self.ivars().externally_disabled.set(disabled);
        let style_disabled = self.ivars().style.borrow().disabled;
        self.setEnabled(!disabled && !style_disabled);
        self.paint_layer();
    }

    fn set_is_accent(&self, accent: bool) {
        if self.ivars().is_accent.replace(accent) != accent {
            self.paint_layer();
        }
    }

    fn set_toggles_on_click(&self, toggles: bool) {
        self.ivars().toggles_on_click.set(toggles);
    }

    fn set_fixed_width(&self, width: f64) {
        self.ivars().fixed_width.set(width);
        self.update_metrics();
    }

    fn ensure_chevron(&self, show: bool, centered_y: bool) {
        self.ivars().has_chevron.set(show);
        self.ivars().center_chevron.set(centered_y);
        if show {
            if self.ivars().chevron.borrow().is_none() {
                let mtm = self.mtm();
                let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                    7.5,
                    unsafe { NSFontWeightBold },
                );
                let base = symbol("chevron.down", "Options");
                let img = base.imageWithSymbolConfiguration(&config).unwrap_or(base);
                img.setTemplate(true);
                let iv = NSImageView::imageViewWithImage(&img, mtm);
                iv.setAccessibilityElement(false);
                self.addSubview(&iv);
                *self.ivars().chevron.borrow_mut() = Some(iv);
            }
        } else if let Some(iv) = self.ivars().chevron.borrow_mut().take() {
            iv.removeFromSuperview();
        }
        self.update_metrics();
        self.paint_layer();
    }

    fn set_variant_menu(&self, menu: Option<&NSMenu>) {
        *self.ivars().variant_menu.borrow_mut() = menu.map(objc2::Message::retain);
        self.ensure_chevron(menu.is_some(), false);
    }

    fn set_click_menu(&self, menu: Option<&NSMenu>, show_chevron: bool) {
        *self.ivars().click_menu.borrow_mut() = menu.map(objc2::Message::retain);
        self.ensure_chevron(show_chevron && menu.is_some(), true);
    }

    fn apply_resolved_style(&self, resolved: &ResolvedControlStyle, tokens: &Tokens) {
        *self.ivars().style.borrow_mut() = resolved.clone();
        *self.ivars().tokens.borrow_mut() = tokens.clone();
        let ext_disabled = self.ivars().externally_disabled.get();
        self.setEnabled(!ext_disabled && !resolved.disabled);
        self.setHidden(resolved.hidden);
        self.update_metrics();
        self.paint_layer();
    }

    fn resolved_font(&self) -> Retained<NSFont> {
        let style = self.ivars().style.borrow();
        let tokens = self.ivars().tokens.borrow();
        let font_size = f64::from(style.font_size.unwrap_or(tokens.typography.body));
        match style.font_weight {
            Some(w) => unsafe {
                NSFont::systemFontOfSize_weight(font_size, appkit_font_weight(w))
            },
            None => NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightMedium }),
        }
    }

    fn shows_icon(&self) -> bool {
        self.image().is_some() && self.imagePosition() != NSCellImagePosition::NoImage
    }

    fn shows_title(&self) -> bool {
        !self.title().is_empty() && self.imagePosition() != NSCellImagePosition::ImageOnly
    }

    fn icon_box_size(&self) -> NSSize {
        let Some(img) = self.image() else {
            return NSSize::ZERO;
        };
        let raw = img.size();
        // Keep flat toolbar icons crisp and proportional (max 15.5pt inside 26-28pt buttons).
        const MAX_ICON: f64 = 15.5;
        let w = raw.width.max(1.0);
        let h = raw.height.max(1.0);
        let scale = (MAX_ICON / w).min(MAX_ICON / h).min(1.0);
        NSSize::new((w * scale).round().max(12.0), (h * scale).round().max(12.0))
    }

    fn layout_subviews(&self) {
        let b = self.bounds();
        let w = b.size.width;
        let h = b.size.height;
        let has_icon = self.shows_icon();
        let has_title = self.shows_title();
        let has_chevron = self.ivars().has_chevron.get();
        let chev_reserve = if has_chevron { 12.0 } else { 0.0 };
        let content_w = (w - chev_reserve).max(0.0);

        self.ivars().icon_view.setHidden(!has_icon);
        self.ivars().label_field.setHidden(!has_title);

        if has_icon && has_title {
            let icon_sz = self.icon_box_size();
            let gap = 5.0;
            let text_fit = self.ivars().label_field.fittingSize();
            let text_h = text_fit.height.ceil().min(h);
            let max_text_w = (content_w - icon_sz.width - gap - 16.0).max(0.0);
            let text_w = text_fit.width.ceil().min(max_text_w);
            let group_w = icon_sz.width + gap + text_w;
            let start_x = ((content_w - group_w) * 0.5).round().max(8.0);
            let icon_y = ((h - icon_sz.height) * 0.5).round();
            let text_y = ((h - text_h) * 0.5).round();
            self.ivars().icon_view.setFrame(NSRect::new(
                NSPoint::new(start_x, icon_y),
                icon_sz,
            ));
            self.ivars().label_field.setFrame(NSRect::new(
                NSPoint::new(start_x + icon_sz.width + gap, text_y),
                NSSize::new(text_w, text_h),
            ));
        } else if has_icon {
            let icon_sz = self.icon_box_size();
            let icon_x = ((content_w - icon_sz.width) * 0.5).round();
            let icon_y = ((h - icon_sz.height) * 0.5).round();
            self.ivars().icon_view.setFrame(NSRect::new(
                NSPoint::new(icon_x, icon_y),
                icon_sz,
            ));
        } else if has_title {
            let text_fit = self.ivars().label_field.fittingSize();
            let text_h = text_fit.height.ceil().min(h);
            let text_w = text_fit.width.ceil().min((content_w - 12.0).max(0.0));
            let text_x = ((content_w - text_w) * 0.5).round();
            let text_y = ((h - text_h) * 0.5).round();
            self.ivars().label_field.setFrame(NSRect::new(
                NSPoint::new(text_x, text_y),
                NSSize::new(text_w, text_h),
            ));
        }

        if let Some(iv) = self.ivars().chevron.borrow().as_ref() {
            let chev_h = 8.0;
            let y = ((h - chev_h) * 0.5).round();
            iv.setFrame(NSRect::new(
                NSPoint::new((w - 12.0).max(2.0), y),
                NSSize::new(8.0, chev_h),
            ));
        }
    }

    fn update_metrics(&self) {
        let style = self.ivars().style.borrow();
        let tokens = self.ivars().tokens.borrow();
        let height = f64::from(style.height.unwrap_or(tokens.metrics.control))
            .round()
            .max(26.0);
        let pad_x = f64::from(style.padding_x.unwrap_or(10.0));
        let fixed = self.ivars().fixed_width.get();
        let has_icon = self.shows_icon();
        let has_title = self.shows_title();
        let has_chevron = self.ivars().has_chevron.get();
        drop(style);
        drop(tokens);

        let font = self.resolved_font();
        self.ivars().label_field.setFont(Some(&font));

        let width = if fixed > 0.0 {
            let extra_pad = f64::from(self.ivars().style.borrow().padding_x.unwrap_or(0.0));
            fixed + extra_pad * 2.0
        } else if has_title {
            let text_w = self.ivars().label_field.fittingSize().width.ceil();
            let icon_w = if has_icon {
                self.icon_box_size().width + 5.0
            } else {
                0.0
            };
            let chev = if has_chevron { 12.0 } else { 0.0 };
            (pad_x * 2.0 + icon_w + text_w + chev).max(height)
        } else {
            let extra_pad = f64::from(self.ivars().style.borrow().padding_x.unwrap_or(0.0));
            height + if has_chevron { 10.0 } else { 0.0 } + extra_pad * 2.0
        };
        let sz = NSSize::new(width.round(), height.round());
        self.ivars().desired_size.set(sz);
        self.setFrameSize(sz);
        self.layout_subviews();
        self.invalidateIntrinsicContentSize();
    }

    fn paint_layer(&self) {
        let style = self.ivars().style.borrow();
        let tokens = self.ivars().tokens.borrow();
        let selected = self.ivars().selected.get();
        let pressed = self.ivars().pressed.get();
        let hovered = self.ivars().hovered.get();
        let enabled = self.isEnabled() && !style.disabled;
        let is_accent = self.ivars().is_accent.get();

        let fill_rgb = if !enabled {
            style.disabled_fill.or(style.fill)
        } else if selected {
            style
                .selected_fill
                .or(style.active_fill)
                .or(Some(if is_accent {
                    tokens.colors.accent
                } else {
                    tokens.colors.selected_fill
                }))
        } else if pressed {
            style
                .active_fill
                .or(style.selected_fill)
                .or(style.hover_fill)
                .or(style.fill)
        } else if hovered {
            style.hover_fill.or(style.fill).or(Some(tokens.colors.hover))
        } else if style.material == ControlMaterial::Transparent {
            None
        } else {
            style.fill.or(if is_accent {
                Some(tokens.colors.accent)
            } else {
                None
            })
        };

        let text_rgb = if !enabled {
            style.muted_text_color.unwrap_or(tokens.colors.muted)
        } else if selected || pressed {
            style
                .active_text_color
                .or(style.text_color)
                .unwrap_or(if is_accent {
                    tokens.colors.selected_text
                } else {
                    tokens.colors.text
                })
        } else {
            style.text_color.unwrap_or(if is_accent {
                tokens.colors.selected_text
            } else {
                tokens.colors.text
            })
        };

        let ink = native_color(text_rgb);
        self.setContentTintColor(Some(&ink));
        self.ivars().icon_view.setContentTintColor(Some(&ink));
        self.ivars().label_field.setTextColor(Some(&ink));
        if let Some(iv) = self.ivars().chevron.borrow().as_ref() {
            iv.setContentTintColor(Some(&ink));
        }
        let font_size = f64::from(style.font_size.unwrap_or(tokens.typography.body));
        let font = match style.font_weight {
            Some(w) => unsafe {
                NSFont::systemFontOfSize_weight(font_size, appkit_font_weight(w))
            },
            None => NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightMedium }),
        };
        self.ivars().label_field.setFont(Some(&font));
        drop(style);
        drop(tokens);
        self.layout_subviews();
        let style = self.ivars().style.borrow();

        self.setWantsLayer(true);
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setCornerRadius(f64::from(style.radius));
            layer.setMasksToBounds(style.shadow != Some(true));
            layer.setBackgroundColor(fill_rgb.map(|rgb| native_color(rgb).CGColor()).as_deref());
            if style.border_width > 0.0
                && let Some(border_rgb) = style.border_color
            {
                layer.setBorderWidth(f64::from(style.border_width));
                layer.setBorderColor(Some(&native_color(border_rgb).CGColor()));
            } else {
                layer.setBorderWidth(0.0);
                layer.setBorderColor(None);
            }
            if style.shadow == Some(true) {
                layer.setShadowOpacity(0.22);
                layer.setShadowRadius(4.0);
                layer.setShadowOffset(NSSize::new(0.0, -1.0));
            } else {
                layer.setShadowOpacity(0.0);
                layer.setShadowRadius(0.0);
            }
            CATransaction::commit();
        }
        self.setAlphaValue(if enabled {
            f64::from(style.opacity)
        } else {
            f64::from(style.opacity) * 0.55
        });
    }
}

struct FlatToolsViewState {
    target: Retained<Target>,
    normal_stack: Retained<NSStackView>,
    vector_stack: Retained<NSStackView>,
    normal_buttons: RefCell<Vec<(usize, Retained<PMFlatToolbarButton>)>>,
    vector_buttons: RefCell<Vec<(usize, Retained<PMFlatToolbarButton>)>>,
    done_button: Retained<PMFlatToolbarButton>,
    select_menu: RefCell<Option<Retained<NSMenu>>>,
    shape_menu: RefCell<Option<Retained<NSMenu>>>,
    vector_mode: Cell<bool>,
    style: RefCell<ResolvedControlStyle>,
    tokens: RefCell<Tokens>,
    desired_size: Cell<NSSize>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMFlatToolsView"]
    #[ivars = FlatToolsViewState]
    struct PMFlatToolsView;

    impl PMFlatToolsView {
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            true
        }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            self.ivars().desired_size.get()
        }
    }
);

fn tool_ax_suffix(command: &str) -> &str {
    match command {
        "toolSelect" => "select",
        "toolAnchor" => "anchor",
        "toolShape" => "shape",
        "toolPen" => "pen",
        "toolText" => "text",
        "toolHand" => "hand",
        "toolZoom" => "zoom",
        "toolRotate" => "rotate",
        "toolEditPoints" => "editPoints",
        "toolBend" => "bend",
        "toolCut" => "cut",
        _ => command,
    }
}

impl PMFlatToolsView {
    fn new(
        mtm: MainThreadMarker,
        target: Retained<Target>,
        tokens: &Tokens,
        style: &ResolvedControlStyle,
        select_menu: Option<&NSMenu>,
        shape_menu: Option<&NSMenu>,
    ) -> Retained<Self> {
        let gap = f64::from(style.gap.unwrap_or(2.0));
        let normal_stack = toolbar_stack(mtm, gap);
        let vector_stack = toolbar_stack(mtm, gap);
        vector_stack.setHidden(true);

        let mut vec_btns = Vec::with_capacity(VECTOR_TOOLS.len());
        for (index, (command, glyph, label)) in VECTOR_TOOLS.iter().enumerate() {
            let btn = PMFlatToolbarButton::new(mtm, tokens, style);
            let img = toolbar_symbol(glyph, label, tokens);
            img.setTemplate(true);
            btn.setImage(Some(&img));
            btn.setTag(index as isize);
            unsafe {
                btn.setTarget(Some(&target));
                btn.setAction(Some(sel!(flatVectorTool:)));
            }
            btn.setToolTip(Some(&NSString::from_str(label)));
            btn.setAccessibilityLabel(Some(&NSString::from_str(label)));
            btn.setAccessibilityIdentifier(Some(&NSString::from_str(&format!(
                "shell.toolbar.tools.{}",
                tool_ax_suffix(command)
            ))));
            btn.set_fixed_width(TOOL_SEGMENT);
            vector_stack.addArrangedSubview(&btn);
            vec_btns.push((index, btn));
        }
        let done_button = PMFlatToolbarButton::new(mtm, tokens, style);
        done_button.setTitle(&NSString::from_str("Done"));
        done_button.setImagePosition(NSCellImagePosition::NoImage);
        done_button.set_is_accent(true);
        unsafe {
            done_button.setTarget(Some(&target));
            done_button.setAction(Some(sel!(vectorDone:)));
        }
        done_button.setToolTip(Some(&NSString::from_str("Done")));
        done_button.setAccessibilityLabel(Some(&NSString::from_str("Done")));
        done_button.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tools.done")));
        done_button.update_metrics();
        vector_stack.addArrangedSubview(&done_button);

        let view: Retained<Self> = unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(FlatToolsViewState {
                    target,
                    normal_stack: normal_stack.clone(),
                    vector_stack: vector_stack.clone(),
                    normal_buttons: RefCell::new(Vec::new()),
                    vector_buttons: RefCell::new(vec_btns),
                    done_button,
                    select_menu: RefCell::new(select_menu.map(objc2::Message::retain)),
                    shape_menu: RefCell::new(shape_menu.map(objc2::Message::retain)),
                    vector_mode: Cell::new(false),
                    style: RefCell::new(style.clone()),
                    tokens: RefCell::new(tokens.clone()),
                    desired_size: Cell::new(NSSize::new(200.0, f64::from(tokens.metrics.control))),
                })),
                initWithFrame: NSRect::ZERO
            ]
        };
        view.setWantsLayer(true);
        view.setAccessibilityElement(false);
        view.setAccessibilityLabel(Some(&NSString::from_str("Tools")));
        view.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tools")));
        view.addSubview(&normal_stack);
        view.addSubview(&vector_stack);

        let segs: Vec<usize> = view.ivars().target.ivars().tool_segments.borrow().clone();
        view.rebuild_normal_buttons(&segs);
        view.apply_resolved_style(style, tokens);
        view
    }

    fn rebuild_normal_buttons(&self, tool_segments: &[usize]) {
        let state = self.ivars();
        let mtm = self.mtm();
        let tokens = state.tokens.borrow().clone();
        let style = state.style.borrow().clone();
        for (_, btn) in state.normal_buttons.borrow().iter() {
            state.normal_stack.removeArrangedSubview(btn);
            btn.removeFromSuperview();
        }
        let mut next = Vec::with_capacity(tool_segments.len());
        for &tool_idx in tool_segments {
            let Some((command, symbol_name, label)) = TOOLS.get(tool_idx) else {
                continue;
            };
            let btn = PMFlatToolbarButton::new(mtm, &tokens, &style);
            let img = toolbar_symbol(symbol_name, label, &tokens);
            img.setTemplate(true);
            btn.setImage(Some(&img));
            btn.setTag(tool_idx as isize);
            unsafe {
                btn.setTarget(Some(&state.target));
                btn.setAction(Some(sel!(flatTool:)));
            }
            btn.setToolTip(Some(&NSString::from_str(label)));
            btn.setAccessibilityLabel(Some(&NSString::from_str(label)));
            btn.setAccessibilityIdentifier(Some(&NSString::from_str(&format!(
                "shell.toolbar.tools.{}",
                tool_ax_suffix(command)
            ))));
            let has_variants = VARIANT_SEGMENTS.contains(&(tool_idx as isize));
            btn.set_fixed_width(
                TOOL_SEGMENT + if has_variants { SEGMENT_MENU_INDICATOR } else { 0.0 },
            );
            if tool_idx as isize == SELECT_SEGMENT {
                btn.set_variant_menu(state.select_menu.borrow().as_deref());
            } else if tool_idx as isize == SHAPE_SEGMENT {
                btn.set_variant_menu(state.shape_menu.borrow().as_deref());
            }
            state.normal_stack.addArrangedSubview(&btn);
            next.push((tool_idx, btn));
        }
        *state.normal_buttons.borrow_mut() = next;
        self.relayout();
    }

    fn apply_resolved_style(&self, resolved: &ResolvedControlStyle, tokens: &Tokens) {
        let state = self.ivars();
        *state.style.borrow_mut() = resolved.clone();
        *state.tokens.borrow_mut() = tokens.clone();
        let gap = f64::from(resolved.gap.unwrap_or(2.0));
        state.normal_stack.setSpacing(gap);
        state.vector_stack.setSpacing(gap);
        for (_, btn) in state.normal_buttons.borrow().iter() {
            btn.apply_resolved_style(resolved, tokens);
        }
        for (_, btn) in state.vector_buttons.borrow().iter() {
            btn.apply_resolved_style(resolved, tokens);
        }
        state.done_button.apply_resolved_style(resolved, tokens);
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setCornerRadius(f64::from(resolved.radius));
            layer.setShadowOpacity(0.0);
            CATransaction::commit();
        }
        self.relayout();
    }

    fn relayout(&self) {
        let state = self.ivars();
        let normal_size = state.normal_stack.fittingSize();
        let vector_size = state.vector_stack.fittingSize();
        state.normal_stack.setFrame(NSRect::new(NSPoint::ZERO, normal_size));
        state.vector_stack.setFrame(NSRect::new(NSPoint::ZERO, vector_size));
        let active_size = if state.vector_mode.get() {
            vector_size
        } else {
            normal_size
        };
        state.desired_size.set(active_size);
        self.setFrameSize(active_size);
        self.invalidateIntrinsicContentSize();
    }

    fn sync_selection(&self, command: &str) {
        let vector_idx = VECTOR_TOOLS.iter().position(|(c, _, _)| *c == command);
        let is_vector = vector_idx.is_some();
        let state = self.ivars();
        state.vector_mode.set(is_vector);
        state.normal_stack.setHidden(is_vector);
        state.vector_stack.setHidden(!is_vector);
        for (tool_idx, btn) in state.normal_buttons.borrow().iter() {
            let active = TOOLS.get(*tool_idx).is_some_and(|(c, _, _)| *c == command);
            btn.set_selected(active);
        }
        for (vec_idx, btn) in state.vector_buttons.borrow().iter() {
            btn.set_selected(vector_idx == Some(*vec_idx));
        }
        self.relayout();
    }

    fn sync_enabled(&self, disabled: &std::collections::BTreeSet<String>) {
        let state = self.ivars();
        for (tool_idx, btn) in state.normal_buttons.borrow().iter() {
            if let Some((cmd, _, _)) = TOOLS.get(*tool_idx) {
                btn.set_externally_disabled(disabled.contains(*cmd));
            }
        }
        for (vec_idx, btn) in state.vector_buttons.borrow().iter() {
            if let Some((cmd, _, _)) = VECTOR_TOOLS.get(*vec_idx) {
                btn.set_externally_disabled(disabled.contains(*cmd));
            }
        }
    }

    fn sync_timeline_tool(&self, glyph: &str, title: &str) {
        let state = self.ivars();
        let tokens = state.tokens.borrow();
        for (tool_idx, btn) in state.normal_buttons.borrow().iter() {
            if *tool_idx as isize == SELECT_SEGMENT {
                let img = toolbar_symbol(glyph, title, &tokens);
                img.setTemplate(true);
                btn.setImage(Some(&img));
                btn.setToolTip(Some(&NSString::from_str(title)));
                btn.setAccessibilityLabel(Some(&NSString::from_str(title)));
                btn.paint_layer();
            }
        }
    }

    fn sync_shape_variant(&self, variant: &str) {
        let Some((_, label, _)) = SHAPES.iter().find(|(v, _, _)| *v == variant) else {
            return;
        };
        let title = format!("Shape: {label} (Q)");
        for (tool_idx, btn) in self.ivars().normal_buttons.borrow().iter() {
            if *tool_idx as isize == SHAPE_SEGMENT {
                btn.setToolTip(Some(&NSString::from_str(&title)));
                btn.setAccessibilityLabel(Some(&NSString::from_str(&title)));
            }
        }
    }

    fn visible_button_count(&self) -> usize {
        if self.ivars().vector_mode.get() {
            self.ivars().vector_buttons.borrow().len() + 1
        } else {
            self.ivars().normal_buttons.borrow().len()
        }
    }

    fn visible_buttons_have_tooltips_and_ax(&self) -> bool {
        let check = |btn: &PMFlatToolbarButton| -> bool {
            btn.toolTip().is_some_and(|t| !t.to_string().is_empty())
                && NSAccessibility::accessibilityLabel(&**btn)
                    .is_some_and(|l| !l.to_string().is_empty())
                && NSAccessibility::accessibilityIdentifier(&**btn)
                    .is_some_and(|id| !id.to_string().is_empty())
        };
        if self.ivars().vector_mode.get() {
            self.ivars()
                .vector_buttons
                .borrow()
                .iter()
                .all(|(_, b)| check(b))
                && check(&self.ivars().done_button)
        } else {
            !self.ivars().normal_buttons.borrow().is_empty()
                && self
                    .ivars()
                    .normal_buttons
                    .borrow()
                    .iter()
                    .all(|(_, b)| check(b))
        }
    }
}

fn component_class_for_kind(kind: UiComponentKind) -> &'static str {
    match kind {
        UiComponentKind::Button => "button",
        UiComponentKind::IconButton => "iconButton",
        UiComponentKind::Segmented => "segmented",
        UiComponentKind::Toggle => "toggle",
        UiComponentKind::Switch => "switch",
        UiComponentKind::Checkbox => "checkbox",
        UiComponentKind::Slider => "slider",
        UiComponentKind::Input => "input",
        UiComponentKind::Select => "select",
        UiComponentKind::MenuButton => "menuButton",
        UiComponentKind::TabBar => "tabBar",
        UiComponentKind::Label => "label",
        UiComponentKind::Badge => "badge",
        UiComponentKind::Icon => "icon",
        UiComponentKind::Row
        | UiComponentKind::Column
        | UiComponentKind::Stack
        | UiComponentKind::Group
        | UiComponentKind::Card
        | UiComponentKind::Section => "card",
        UiComponentKind::Divider | UiComponentKind::Spacer | UiComponentKind::Progress => "",
    }
}

fn resolve_component_style(
    tokens: &Tokens,
    controls: &ControlStyleRegistry,
    kind: UiComponentKind,
    surface: &str,
    spec: &UiComponentSpec,
) -> ResolvedControlStyle {
    let class = component_class_for_kind(kind);
    let mut r = controls.resolve(tokens, class, surface, &spec.id);
    if let Some(s) = &spec.style {
        r.has_override = true;
        if let Some(m) = s.material {
            r.material = m.resolve_with_accessibility(tokens.accessibility.reduce_transparency);
        }
        if let Some(sh) = s.shape {
            r.shape = sh;
        }
        if let Some(rad) = s.radius {
            r.radius = rad;
        } else if s.shape.is_some() {
            let eff_h = s.height.or(r.height).unwrap_or(tokens.metrics.control);
            r.radius = match r.shape {
                ControlShape::Square => 0.0,
                ControlShape::Capsule | ControlShape::Pill => eff_h * 0.5,
                ControlShape::Rounded | ControlShape::Auto => tokens.metrics.control_radius,
            };
        }
        if s.fill.is_some() { r.fill = s.fill; }
        if s.hover_fill.is_some() { r.hover_fill = s.hover_fill; }
        if s.active_fill.is_some() { r.active_fill = s.active_fill; }
        if s.selected_fill.is_some() { r.selected_fill = s.selected_fill; }
        if s.disabled_fill.is_some() { r.disabled_fill = s.disabled_fill; }
        if s.text_color.is_some() { r.text_color = s.text_color; }
        if s.active_text_color.is_some() { r.active_text_color = s.active_text_color; }
        if s.muted_text_color.is_some() { r.muted_text_color = s.muted_text_color; }
        if s.border_color.is_some() { r.border_color = s.border_color; }
        if let Some(bw) = s.border_width { r.border_width = bw; }
        if s.accent.is_some() { r.accent = s.accent; }
        if s.glass_tint.is_some() { r.glass_tint = s.glass_tint; }
        if s.glass_opacity.is_some() { r.glass_opacity = s.glass_opacity; }
        if let Some(op) = s.opacity { r.opacity = op; }
        if s.shadow.is_some() { r.shadow = s.shadow; }
        if s.height.is_some() { r.height = s.height; }
        if s.padding_x.is_some() { r.padding_x = s.padding_x; }
        if s.padding_y.is_some() { r.padding_y = s.padding_y; }
        if s.gap.is_some() { r.gap = s.gap; }
        if s.font_size.is_some() { r.font_size = s.font_size; }
        if s.font_weight.is_some() { r.font_weight = s.font_weight; }
        if s.variant.is_some() { r.variant = s.variant.clone(); }
        if let Some(h) = s.hidden { r.hidden = h; }
        if let Some(d) = s.disabled { r.disabled = d; }
    }
    if !r.has_override {
        r.fill = Some(tokens.colors.field);
        r.hover_fill = Some(tokens.colors.hover);
        r.selected_fill = Some(tokens.colors.selected_fill);
        r.border_color = Some(tokens.colors.hairline);
        r.border_width = tokens.metrics.border.max(1.0);
    }
    match spec.variant.as_deref() {
        Some("accent") | Some("primary") => {
            if r.fill.is_none() || spec.style.as_ref().is_none_or(|s| s.fill.is_none()) {
                r.fill = Some(r.accent.unwrap_or(tokens.colors.accent));
                r.text_color = r.text_color.or(Some(tokens.colors.selected_text));
            }
        }
        Some("destructive") => {
            if spec.style.as_ref().is_none_or(|s| s.fill.is_none()) {
                r.fill = Some(tokens.colors.danger);
                r.text_color = r.text_color.or(Some(tokens.colors.selected_text));
            }
        }
        Some("quiet") | Some("subtle") => {
            if spec.style.as_ref().is_none_or(|s| s.fill.is_none()) {
                r.material = ControlMaterial::Transparent;
                r.fill = None;
                r.border_width = 0.0;
            }
        }
        _ => {}
    }
    r
}

/// `registry` with every control bound to a panel (`stateKey:
/// "panels.<id>"`) given whether that panel is docked as its value.
fn bind_panel_state(
    registry: &ControlStyleRegistry,
    open: &std::collections::BTreeSet<String>,
) -> ControlStyleRegistry {
    fn bind(spec: &mut pm_design::UiComponentSpec, open: &std::collections::BTreeSet<String>) {
        if let Some(panel) = spec.state_key.as_deref().and_then(|k| k.strip_prefix("panels.")) {
            spec.value = Some(serde_json::Value::Bool(open.contains(panel)));
        }
        for child in &mut spec.children {
            bind(child, open);
        }
    }
    let mut bound = registry.clone();
    for mount in bound.components.values_mut() {
        bind(&mut mount.component, open);
    }
    bound
}

/// Between a toolbar cluster's segment commands in its identifier.
const GROUP_SEPARATOR: char = '\u{1e}';
/// A toolbar control's identifier read back as its command and arguments.
fn command_and_args(id: &str) -> (String, Vec<serde_json::Value>) {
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
const COMMAND_ARGS: char = '\u{1f}';

fn wire_component_command(view: &NSView, target: &Target, command: Option<&str>, fallback_id: &str) {
    wire_component_command_with(view, target, command, fallback_id, None);
}

/// As the window's own rails do (`kit`): the command runs with `args`
/// (an array spreads into several arguments).
fn wire_component_command_with(
    view: &NSView,
    target: &Target,
    command: Option<&str>,
    fallback_id: &str,
    args: Option<&serde_json::Value>,
) {
    if let Some(cmd) = command
        && !cmd.trim().is_empty()
        && is_protected_command(cmd).is_none()
    {
        let id = match args {
            Some(args) => format!("{cmd}{COMMAND_ARGS}{args}"),
            None => cmd.to_owned(),
        };
        view.setIdentifier(Some(&NSString::from_str(&id)));
        unsafe {
            let _: () = msg_send![view, setTarget: target];
            let _: () = msg_send![view, setAction: sel!(extToolbarAct:)];
        }
    } else {
        view.setIdentifier(Some(&NSString::from_str(fallback_id)));
    }
}

/// Renders a validated [`UiComponentSpec`] tree into native AppKit views for
/// toolbar mounting.
fn build_native_component_view(
    mtm: MainThreadMarker,
    target: &Target,
    tokens: &Tokens,
    controls: &ControlStyleRegistry,
    spec: &UiComponentSpec,
) -> Retained<NSView> {
    let resolved = resolve_component_style(tokens, controls, spec.kind, "toolbar", spec);
    let a11y_label = spec.effective_accessibility_label();
    let tip = spec
        .tooltip
        .as_deref()
        .or(spec.label.as_deref())
        .unwrap_or(&a11y_label);

    match spec.kind {
        UiComponentKind::Row
        | UiComponentKind::Column
        | UiComponentKind::Stack
        | UiComponentKind::Group
        | UiComponentKind::Card
        | UiComponentKind::Section => {
            let stack = NSStackView::new(mtm);
            let vertical = matches!(spec.kind, UiComponentKind::Column | UiComponentKind::Section);
            stack.setOrientation(if vertical {
                NSUserInterfaceLayoutOrientation::Vertical
            } else {
                NSUserInterfaceLayoutOrientation::Horizontal
            });
            stack.setAlignment(if vertical {
                NSLayoutAttribute::Leading
            } else {
                NSLayoutAttribute::CenterY
            });
            stack.setSpacing(f64::from(resolved.gap.unwrap_or(tokens.space.xs)));
            stack.setDetachesHiddenViews(true);
            let px = f64::from(resolved.padding_x.unwrap_or(0.0));
            let py = f64::from(resolved.padding_y.unwrap_or(0.0));
            if px > 0.0 || py > 0.0 {
                stack.setEdgeInsets(NSEdgeInsets {
                    top: py,
                    left: px,
                    bottom: py,
                    right: px,
                });
            }
            for child in &spec.children {
                let child_view = build_native_component_view(mtm, target, tokens, controls, child);
                stack.addArrangedSubview(&child_view);
            }
            if resolved.fill.is_some() || resolved.border_width > 0.0 {
                stack.setWantsLayer(true);
                if let Some(layer) = stack.layer() {
                    CATransaction::begin();
                    CATransaction::setDisableActions(true);
                    layer.setCornerRadius(f64::from(resolved.radius));
                    if resolved.material != ControlMaterial::Transparent
                        && let Some(rgb) = resolved.fill
                    {
                        layer.setBackgroundColor(Some(&native_color(rgb).CGColor()));
                    }
                    if resolved.border_width > 0.0
                        && let Some(b) = resolved.border_color
                    {
                        layer.setBorderWidth(f64::from(resolved.border_width));
                        layer.setBorderColor(Some(&native_color(b).CGColor()));
                    }
                    CATransaction::commit();
                }
            }
            stack.setHidden(resolved.hidden);
            stack.setAlphaValue(f64::from(resolved.opacity));
            stack.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            stack.setAccessibilityIdentifier(Some(&NSString::from_str(&spec.id)));
            stack.setFrameSize(stack.fittingSize());
            Retained::into_super(stack)
        }
        UiComponentKind::Button | UiComponentKind::IconButton | UiComponentKind::Toggle => {
            let btn = PMFlatToolbarButton::new(mtm, tokens, &resolved);
            let title = if spec.kind == UiComponentKind::IconButton {
                ""
            } else {
                spec.label.as_deref().unwrap_or("")
            };
            btn.setTitle(&NSString::from_str(title));
            if let Some(icon) = spec.icon.as_deref()
                && let Some(img) = extension_toolbar_image(icon, &a11y_label, tokens)
            {
                btn.setImage(Some(&img));
                btn.setImagePosition(if title.is_empty() {
                    NSCellImagePosition::ImageOnly
                } else {
                    NSCellImagePosition::ImageLeading
                });
            } else if !title.is_empty() {
                btn.setImagePosition(NSCellImagePosition::NoImage);
            }
            if spec.kind == UiComponentKind::Toggle {
                btn.set_toggles_on_click(true);
                btn.set_selected(spec.value.as_ref().and_then(|v| v.as_bool()).unwrap_or(false));
            } else if let Some(on) = spec.value.as_ref().and_then(|v| v.as_bool()) {
                // A switch bound to state (a panel's docked or not) shows it.
                btn.set_selected(on);
            }
            btn.setToolTip(Some(&NSString::from_str(tip)));
            btn.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            btn.setAccessibilityIdentifier(Some(&NSString::from_str(&spec.id)));
            wire_component_command_with(&btn, target, spec.command.as_deref(), &spec.id, spec.command_args.as_ref());
            btn.update_metrics();
            btn.paint_layer();
            Retained::into_super(Retained::into_super(Retained::into_super(btn)))
        }
        UiComponentKind::Segmented | UiComponentKind::TabBar => {
            let stack = toolbar_stack(mtm, f64::from(resolved.gap.unwrap_or(2.0)));
            let selected_val = spec.value.as_ref().and_then(|v| v.as_str());
            for opt in &spec.options {
                let btn = PMFlatToolbarButton::new(mtm, tokens, &resolved);
                btn.setTitle(&NSString::from_str(&opt.label));
                if let Some(icon) = opt.icon.as_deref()
                    && let Some(img) = extension_toolbar_image(icon, &opt.label, tokens)
                {
                    btn.setImage(Some(&img));
                    btn.setImagePosition(NSCellImagePosition::ImageLeading);
                } else {
                    btn.setImagePosition(NSCellImagePosition::NoImage);
                }
                let is_sel = opt.active.unwrap_or(false) || selected_val == Some(opt.id.as_str());
                btn.set_selected(is_sel);
                let opt_tip = opt.tooltip.as_deref().unwrap_or(&opt.label);
                btn.setToolTip(Some(&NSString::from_str(opt_tip)));
                btn.setAccessibilityLabel(Some(&NSString::from_str(&opt.label)));
                btn.setAccessibilityIdentifier(Some(&NSString::from_str(&opt.id)));
                let cmd = opt.command.as_deref().or(spec.command.as_deref());
                // A tab or segment runs its command with the spec's
                // arguments, else its own id (a page bar's page).
                let args = spec.command_args.clone().unwrap_or_else(|| serde_json::json!(opt.id));
                wire_component_command_with(&btn, target, cmd, &opt.id, Some(&args));
                btn.update_metrics();
                btn.paint_layer();
                stack.addArrangedSubview(&btn);
            }
            stack.setHidden(resolved.hidden);
            stack.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            stack.setAccessibilityIdentifier(Some(&NSString::from_str(&spec.id)));
            stack.setFrameSize(stack.fittingSize());
            Retained::into_super(stack)
        }
        UiComponentKind::MenuButton => {
            let btn = PMFlatToolbarButton::new(mtm, tokens, &resolved);
            let title = spec.label.as_deref().unwrap_or("");
            btn.setTitle(&NSString::from_str(title));
            if let Some(icon) = spec.icon.as_deref()
                && let Some(img) = extension_toolbar_image(icon, &a11y_label, tokens)
            {
                btn.setImage(Some(&img));
                btn.setImagePosition(if title.is_empty() {
                    NSCellImagePosition::ImageOnly
                } else {
                    NSCellImagePosition::ImageLeading
                });
            } else {
                btn.setImagePosition(NSCellImagePosition::NoImage);
            }
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            for opt in &spec.options {
                let cmd = opt.command.as_deref().or(spec.command.as_deref()).unwrap_or("");
                let row = if !cmd.is_empty() && is_protected_command(cmd).is_none() {
                    let item = named_item(mtm, &opt.label, cmd);
                    unsafe {
                        item.setTarget(Some(target));
                        item.setAction(Some(sel!(extToolbarMenuAct:)));
                    }
                    item
                } else {
                    let item = named_item(mtm, &opt.label, "");
                    item.setEnabled(false);
                    item
                };
                if opt.active == Some(true) {
                    row.setState(NSControlStateValueOn);
                }
                if let Some(t_str) = &opt.tooltip {
                    row.setToolTip(Some(&NSString::from_str(t_str)));
                }
                menu.addItem(&row);
            }
            btn.set_click_menu(Some(&menu), true);
            btn.setToolTip(Some(&NSString::from_str(tip)));
            btn.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            btn.setAccessibilityIdentifier(Some(&NSString::from_str(&spec.id)));
            wire_component_command_with(&btn, target, spec.command.as_deref(), &spec.id, spec.command_args.as_ref());
            btn.update_metrics();
            btn.paint_layer();
            Retained::into_super(Retained::into_super(Retained::into_super(btn)))
        }
        UiComponentKind::Select => {
            let popup = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                NSRect::ZERO,
                false,
            );
            popup.setControlSize(NSControlSize::Regular);
            let selected_val = spec.value.as_ref().and_then(|v| v.as_str());
            for (idx, opt) in spec.options.iter().enumerate() {
                popup.addItemWithTitle(&NSString::from_str(&opt.label));
                if let Some(item) = popup.itemAtIndex(idx as isize) {
                    let cmd = opt.command.as_deref().or(spec.command.as_deref()).unwrap_or("");
                    if !cmd.is_empty() && is_protected_command(cmd).is_none() {
                        unsafe {
                            item.setRepresentedObject(Some(&NSString::from_str(cmd)));
                            item.setTarget(Some(target));
                            item.setAction(Some(sel!(extToolbarMenuAct:)));
                        }
                    }
                    if opt.active == Some(true) || selected_val == Some(opt.id.as_str()) {
                        popup.selectItemAtIndex(idx as isize);
                    }
                }
            }
            if resolved.wants_flat_native_replacement() {
                popup.setBordered(false);
                popup.setWantsLayer(true);
                if let Some(layer) = popup.layer() {
                    layer.setCornerRadius(f64::from(resolved.radius));
                    if let Some(rgb) = resolved.fill {
                        layer.setBackgroundColor(Some(&native_color(rgb).CGColor()));
                    }
                }
            }
            popup.setToolTip(Some(&NSString::from_str(tip)));
            popup.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            popup.setIdentifier(Some(&NSString::from_str(&spec.id)));
            popup.setEnabled(!resolved.disabled);
            popup.setHidden(resolved.hidden);
            popup.sizeToFit();
            Retained::into_super(Retained::into_super(Retained::into_super(popup)))
        }
        UiComponentKind::Switch => {
            let sw = NSSwitch::initWithFrame(NSSwitch::alloc(mtm), NSRect::ZERO);
            let on = spec.value.as_ref().and_then(|v| v.as_bool()).unwrap_or(false);
            sw.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            sw.setToolTip(Some(&NSString::from_str(tip)));
            sw.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            wire_component_command(&sw, target, spec.command.as_deref(), &spec.id);
            sw.setEnabled(!resolved.disabled);
            sw.setHidden(resolved.hidden);
            sw.sizeToFit();
            Retained::into_super(Retained::into_super(sw))
        }
        UiComponentKind::Checkbox => {
            let cb = NSButton::initWithFrame(NSButton::alloc(mtm), NSRect::ZERO);
            cb.setButtonType(NSButtonType::Switch);
            cb.setTitle(&NSString::from_str(spec.label.as_deref().unwrap_or("")));
            let on = spec.value.as_ref().and_then(|v| v.as_bool()).unwrap_or(false);
            cb.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            cb.setToolTip(Some(&NSString::from_str(tip)));
            cb.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            wire_component_command(&cb, target, spec.command.as_deref(), &spec.id);
            cb.setEnabled(!resolved.disabled);
            cb.setHidden(resolved.hidden);
            cb.sizeToFit();
            Retained::into_super(Retained::into_super(cb))
        }
        UiComponentKind::Slider => {
            let slider = NSSlider::initWithFrame(
                NSSlider::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(96.0, 20.0)),
            );
            slider.setMinValue(0.0);
            slider.setMaxValue(1.0);
            slider.setDoubleValue(
                spec.value
                    .as_ref()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.5)
                    .clamp(0.0, 1.0),
            );
            if let Some(rgb) = resolved.accent.or(resolved.selected_fill)
                && slider.respondsToSelector(sel!(setTrackFillColor:))
            {
                slider.setTrackFillColor(Some(&native_color(rgb)));
            }
            slider.setToolTip(Some(&NSString::from_str(tip)));
            slider.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            wire_component_command(&slider, target, spec.command.as_deref(), &spec.id);
            slider.setEnabled(!resolved.disabled);
            slider.setHidden(resolved.hidden);
            Retained::into_super(Retained::into_super(slider))
        }
        UiComponentKind::Input => {
            let height = f64::from(resolved.height.unwrap_or(24.0));
            let field = NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(120.0, height)),
            );
            field.setEditable(true);
            field.setSelectable(true);
            field.setControlSize(NSControlSize::Regular);
            field.setPlaceholderString(spec.label.as_deref().map(NSString::from_str).as_deref());
            if let Some(val) = spec.value.as_ref().and_then(|v| v.as_str()) {
                field.setStringValue(&NSString::from_str(val));
            }
            if resolved.wants_flat_native_replacement() {
                field.setBezeled(false);
                field.setDrawsBackground(true);
                field.setBackgroundColor(Some(&native_color(
                    resolved.fill.unwrap_or(tokens.colors.field),
                )));
                field.setWantsLayer(true);
                if let Some(layer) = field.layer() {
                    layer.setCornerRadius(f64::from(resolved.radius));
                    if resolved.border_width > 0.0
                        && let Some(b) = resolved.border_color
                    {
                        layer.setBorderWidth(f64::from(resolved.border_width));
                        layer.setBorderColor(Some(&native_color(b).CGColor()));
                    }
                }
            } else {
                field.setBezeled(true);
            }
            if let Some(rgb) = resolved.text_color {
                field.setTextColor(Some(&native_color(rgb)));
            }
            field.setToolTip(Some(&NSString::from_str(tip)));
            field.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            wire_component_command(&field, target, spec.command.as_deref(), &spec.id);
            field.setEnabled(!resolved.disabled);
            field.setHidden(resolved.hidden);
            Retained::into_super(Retained::into_super(field))
        }
        UiComponentKind::Label | UiComponentKind::Badge => {
            let text = spec.label.as_deref().unwrap_or(&spec.id);
            let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            let size = f64::from(resolved.font_size.unwrap_or(if spec.kind == UiComponentKind::Badge {
                tokens.typography.minimum
            } else {
                tokens.typography.body
            }));
            let font = match resolved.font_weight {
                Some(w) => unsafe { NSFont::systemFontOfSize_weight(size, appkit_font_weight(w)) },
                None => NSFont::systemFontOfSize(size),
            };
            label.setFont(Some(&font));
            label.setTextColor(Some(&native_color(
                resolved.text_color.unwrap_or(tokens.colors.text),
            )));
            label.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            label.setIdentifier(Some(&NSString::from_str(&spec.id)));
            label.sizeToFit();
            if spec.kind == UiComponentKind::Badge {
                let sz = label.frame().size;
                let wrap = NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(NSPoint::ZERO, NSSize::new(sz.width + 12.0, (sz.height + 6.0).max(20.0))),
                );
                wrap.setWantsLayer(true);
                if let Some(layer) = wrap.layer() {
                    layer.setCornerRadius(f64::from(resolved.radius));
                    layer.setBackgroundColor(Some(&native_color(
                        resolved.fill.unwrap_or(tokens.colors.fill),
                    ).CGColor()));
                    if resolved.border_width > 0.0
                        && let Some(b) = resolved.border_color
                    {
                        layer.setBorderWidth(f64::from(resolved.border_width));
                        layer.setBorderColor(Some(&native_color(b).CGColor()));
                    }
                }
                label.setFrameOrigin(NSPoint::new(6.0, 3.0));
                wrap.addSubview(&label);
                wrap.setHidden(resolved.hidden);
                wrap
            } else {
                label.setHidden(resolved.hidden);
                Retained::into_super(Retained::into_super(label))
            }
        }
        UiComponentKind::Icon => {
            let img = spec
                .icon
                .as_deref()
                .and_then(|ic| extension_toolbar_image(ic, &a11y_label, tokens))
                .unwrap_or_else(|| toolbar_symbol("sparkles", &a11y_label, tokens));
            let iv = NSImageView::imageViewWithImage(&img, mtm);
            iv.setContentTintColor(Some(&native_color(
                resolved.text_color.unwrap_or(tokens.colors.text),
            )));
            iv.setToolTip(Some(&NSString::from_str(tip)));
            iv.setAccessibilityLabel(Some(&NSString::from_str(&a11y_label)));
            iv.setIdentifier(Some(&NSString::from_str(&spec.id)));
            iv.setHidden(resolved.hidden);
            iv.setFrameSize(NSSize::new(20.0, 20.0));
            Retained::into_super(Retained::into_super(iv))
        }
        UiComponentKind::Divider => {
            let line = NSBox::initWithFrame(
                NSBox::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(1.0, 18.0)),
            );
            line.setBoxType(NSBoxType::Custom);
            line.setBorderWidth(0.0);
            line.setFillColor(&native_color(
                resolved.border_color.unwrap_or(tokens.colors.separator),
            ));
            line.setHidden(resolved.hidden);
            Retained::into_super(line)
        }
        UiComponentKind::Spacer => {
            let spacer = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(
                    NSPoint::ZERO,
                    NSSize::new(f64::from(resolved.gap.unwrap_or(8.0)), 1.0),
                ),
            );
            spacer.setHidden(resolved.hidden);
            spacer
        }
        UiComponentKind::Progress => {
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(mtm),
                NSRect::ZERO,
            );
            bar.setStyle(NSProgressIndicatorStyle::Spinning);
            bar.setControlSize(NSControlSize::Small);
            if let Some(val) = spec.value.as_ref().and_then(|v| v.as_f64()) {
                bar.setIndeterminate(false);
                bar.setMinValue(0.0);
                bar.setMaxValue(1.0);
                bar.setDoubleValue(val.clamp(0.0, 1.0));
            } else {
                bar.setIndeterminate(true);
            }
            bar.sizeToFit();
            bar.setHidden(resolved.hidden);
            Retained::into_super(bar)
        }
    }
}

/// Probe snapshot produced by [`probe_toolbar_with_controls`] for verifying
/// flat/square replacement, capsule reset, custom component mounts, and Settings
/// protection on the real unified `NSToolbar`.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarControlProbe {
    pub tools_is_flat_replacement: bool,
    pub tools_item_bordered: bool,
    pub tools_border_shape_capsule: bool,
    pub tools_corner_radius: f64,
    pub tools_button_count: usize,
    pub tools_has_tooltips_and_ax: bool,
    pub add_is_flat_replacement: bool,
    pub add_menu_item_count: usize,
    pub add_is_menu_only: bool,
    pub add_item_bordered: bool,
    pub export_item_bordered: bool,
    pub settings_item_bordered: bool,
    pub settings_item_hidden: bool,
    pub settings_present: bool,
}

fn count_component_buttons(view: &NSView) -> (usize, bool) {
    if view.isHidden() {
        return (0, true);
    }
    if let Some(btn) = view.downcast_ref::<PMFlatToolbarButton>() {
        let ok = btn.toolTip().is_some_and(|t| !t.to_string().is_empty())
            && NSAccessibility::accessibilityLabel(&**btn)
                .is_some_and(|l| !l.to_string().is_empty())
            && NSAccessibility::accessibilityIdentifier(&**btn)
                .is_some_and(|id| !id.to_string().is_empty());
        return (1, ok);
    }
    if let Some(btn) = view.downcast_ref::<NSButton>() {
        let ok = NSAccessibility::accessibilityLabel(btn)
            .is_some_and(|l| !l.to_string().is_empty());
        return (1, ok);
    }
    let mut count = 0;
    let mut all_ok = true;
    for child in view.subviews().to_vec() {
        let (c, ok) = count_component_buttons(&child);
        count += c;
        all_ok &= ok;
    }
    (count, all_ok)
}

fn inspect_toolbar_probe(toolbar: &NSToolbar, delegate: &ToolbarDelegate) -> ToolbarControlProbe {
    let items = toolbar.items().to_vec();
    let find = |id: &str| items.iter().find(|i| i.itemIdentifier().to_string() == id).cloned();

    let tools_item = find("tools").expect("Tools item");
    let tools_view = tools_item.view();
    let flat_tools = tools_view
        .as_ref()
        .and_then(|v| v.downcast_ref::<PMFlatToolsView>());
    let seg_tools = tools_view
        .as_ref()
        .and_then(|v| v.downcast_ref::<SegmentedControl>());

    let tools_is_flat_replacement = flat_tools.is_some();
    let tools_item_bordered = tools_item.isBordered();
    let tools_border_shape_capsule = seg_tools.is_some_and(|c| {
        !c.respondsToSelector(sel!(borderShape)) || c.borderShape() == NSControlBorderShape::Capsule
    });
    let tools_corner_radius = if let Some(flat) = flat_tools {
        flat.ivars()
            .normal_buttons
            .borrow()
            .first()
            .and_then(|(_, b)| b.layer())
            .map(|l| l.cornerRadius())
            .or_else(|| flat.layer().map(|l| l.cornerRadius()))
            .unwrap_or(0.0)
    } else if let Some(view) = tools_view.as_ref() {
        view.layer().map(|l| l.cornerRadius()).unwrap_or(0.0)
    } else {
        0.0
    };
    let (tools_button_count, tools_has_tooltips_and_ax) = if let Some(flat) = flat_tools {
        (
            flat.visible_button_count(),
            flat.visible_buttons_have_tooltips_and_ax(),
        )
    } else if let Some(seg) = seg_tools {
        let count = seg.segmentCount().max(0) as usize;
        let ok = count > 0
            && NSAccessibility::accessibilityLabel(&**seg)
                .is_some_and(|l| !l.to_string().is_empty())
            && (0..count).all(|i| {
                seg.toolTipForSegment(i as isize)
                    .is_some_and(|t| !t.to_string().is_empty())
            });
        (count, ok)
    } else if let Some(view) = tools_view.as_ref() {
        let (count, ok) = count_component_buttons(view);
        (count, count > 0 && ok)
    } else {
        (0, false)
    };

    let add_item = find("add").expect("Add item");
    let add_view = add_item.view();
    let add_flat_btn = flat_button_in(add_view.as_deref());
    let add_is_flat_replacement = add_flat_btn.is_some();
    let add_menu_item_count = if let Some(btn) = add_flat_btn {
        let click_menu = btn.ivars().click_menu.borrow();
        let canonical = delegate.ivars().add_menu.borrow();
        match (click_menu.as_ref(), canonical.as_ref()) {
            (Some(cm), Some(am)) if std::ptr::eq(&**cm, &**am) => {
                am.numberOfItems().max(0) as usize
            }
            _ => 0,
        }
    } else if let Some(menu_item) = add_item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>() {
        menu_item.menu().numberOfItems().max(0) as usize
    } else {
        0
    };
    let export_item = find("export").expect("Export item");
    let settings_item = find("settings");

    ToolbarControlProbe {
        tools_is_flat_replacement,
        tools_item_bordered,
        tools_border_shape_capsule,
        tools_corner_radius,
        tools_button_count,
        tools_has_tooltips_and_ax,
        add_is_flat_replacement,
        add_menu_item_count,
        add_is_menu_only: add_item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>().is_some()
            && add_item.action().is_none(),
        add_item_bordered: add_item.isBordered(),
        export_item_bordered: export_item.isBordered(),
        settings_item_bordered: settings_item.as_ref().is_some_and(|i| i.isBordered()),
        settings_item_hidden: settings_item.as_ref().is_none_or(|i| i.isHidden()),
        settings_present: settings_item.is_some(),
    }
}

/// Builds a unified toolbar on an offscreen window, applies `registry`, and
/// inspects the resulting native toolbar items (`tests/toolbar_tools.rs`).
#[doc(hidden)]
pub fn probe_toolbar_with_controls(
    mtm: MainThreadMarker,
    registry: &ControlStyleRegistry,
) -> ToolbarControlProbe {
    let tokens = crate::scale().clone();
    let target = Target::new(
        mtm,
        TOOLBAR.iter().map(|s| (s.to_string(), vec![])).collect(),
        None,
    );
    let delegate = ToolbarDelegate::new(mtm, target.clone(), tokens.clone());
    let toolbar = NSToolbar::initWithIdentifier(
        NSToolbar::alloc(mtm),
        &NSString::from_str("pm.tools.controls.probe"),
    );
    toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(1440., 900.)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setToolbar(Some(&toolbar));
    window.orderBack(None);
    apply_toolbar_controls_on_delegate(
        mtm,
        &toolbar,
        &delegate,
        &target,
        &tokens,
        registry,
        false,
        "toolSelect",
        &std::collections::BTreeSet::new(),
        &(TOOLS[0].1, TOOLS[0].2.to_owned()),
        "rect",
        None,
        None,
    );
    if let Some(view) = window.contentView() {
        view.layoutSubtreeIfNeeded();
    }
    let probe = inspect_toolbar_probe(&toolbar, &delegate);
    window.close();
    probe
}

fn resolve_tab_style(tokens: &Tokens, registry: &ControlStyleRegistry) -> ResolvedControlStyle {
    let tab = registry.resolve(tokens, "tab", "toolbar", "toolbar.title");
    if tab.has_override {
        return tab;
    }
    registry.resolve(tokens, "label", "toolbar", "toolbar.title")
}

fn zone_component_mounts<'a>(
    registry: &'a ControlStyleRegistry,
    zone: &str,
) -> Vec<&'a pm_design::UiComponentMount> {
    let prefixes: &[&str] = match zone {
        "leading" => &["toolbar.leading"],
        "center" => &["toolbar.center"],
        "after-add" => &["toolbar.afterAdd", "toolbar.after-add"],
        "trailing" => &["toolbar.trailing"],
        _ => &[],
    };
    registry
        .components
        .iter()
        .filter(|(k, _)| {
            prefixes
                .iter()
                .any(|p| *k == *p || k.starts_with(&format!("{p}.")))
        })
        .map(|(_, m)| m)
        .collect()
}

fn toolbar_menu_for(
    delegate: &ToolbarDelegate,
    toolbar: &NSToolbar,
    name: &str,
) -> Option<Retained<NSMenu>> {
    let canonical = match name {
        "add" => delegate.ivars().add_menu.borrow().clone(),
        "tasks" => delegate.ivars().tasks_menu.borrow().clone(),
        _ => None,
    };
    canonical.or_else(|| {
        toolbar
            .items()
            .iter()
            .find(|item| item.itemIdentifier().to_string() == name)
            .and_then(|item| item.downcast::<objc2_app_kit::NSMenuToolbarItem>().ok())
            .map(|item| item.menu())
    })
}

/// `view` in a stack that centres it at its own size, as the bar's
/// extension items sit.
fn centered_toolbar_view(mtm: MainThreadMarker, view: &NSView) -> Retained<NSView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setAlignment(NSLayoutAttribute::CenterY);
    stack.setSpacing(0.);
    // Its height is its own: a stack still stretches a view that hugs loosely.
    view.setContentHuggingPriority_forOrientation(1000., NSLayoutConstraintOrientation::Vertical);
    stack.addArrangedSubview(view);
    Retained::into_super(stack)
}

/// The flat button an item shows, directly or centred in its stack.
fn flat_button_in(view: Option<&NSView>) -> Option<Retained<PMFlatToolbarButton>> {
    let view = view?;
    if let Some(btn) = view.downcast_ref::<PMFlatToolbarButton>() {
        return Some(objc2::Message::retain(btn));
    }
    let first = view.downcast_ref::<NSStackView>()?.arrangedSubviews().firstObject()?;
    first.downcast::<PMFlatToolbarButton>().ok()
}

fn swap_toolbar_item_in_place(
    toolbar: &NSToolbar,
    delegate: &ToolbarDelegate,
    name: &str,
    replacement: &Retained<NSToolbarItem>,
) {
    delegate
        .ivars()
        .items
        .borrow_mut()
        .insert(name.to_owned(), replacement.clone());
    if let Some(idx) = toolbar
        .items()
        .iter()
        .position(|it| it.itemIdentifier().to_string() == name)
    {
        toolbar.removeItemAtIndex(idx as isize);
        toolbar.insertItemWithItemIdentifier_atIndex(&NSString::from_str(name), idx as isize);
    }
}

fn sync_flat_button_from_toolbar_item(
    btn: &PMFlatToolbarButton,
    name: &str,
    item: &NSToolbarItem,
    base: Option<&ToolbarAppearance>,
    tokens: &Tokens,
    target: &Target,
    export_activity: Option<ExportActivity>,
    shown_task_status: Option<&TaskStatus>,
    canonical_menu: Option<&NSMenu>,
) {
    let image = item.image().or_else(|| base.and_then(|b| b.image.clone()));
    btn.setImage(image.as_deref());
    match name {
        "add" => {
            btn.setTitle(&NSString::from_str(""));
            btn.setImagePosition(NSCellImagePosition::ImageOnly);
            let fallback = if canonical_menu.is_none() {
                item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>()
                    .map(|m| m.menu())
            } else {
                None
            };
            btn.set_click_menu(canonical_menu.or(fallback.as_deref()), true);
            btn.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.add")));
        }
        "export" => {
            let title = export_activity
                .map(|a| a.title())
                .unwrap_or_else(|| item.title().to_string());
            btn.setTitle(&NSString::from_str(&title));
            btn.setImagePosition(if title.is_empty() {
                NSCellImagePosition::ImageOnly
            } else {
                NSCellImagePosition::ImageLeading
            });
            btn.set_is_accent(true);
            btn.setTag(TOOLBAR.iter().position(|n| *n == "export").unwrap() as isize);
            unsafe {
                btn.setTarget(Some(target));
                // Export, or Create Project while a storyboard shows.
                btn.setAction(Some(item.action().unwrap_or(sel!(act:))));
            }
            btn.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.export")));
        }
        "panelLibrary" => {
            btn.setTitle(&NSString::from_str(""));
            btn.setImagePosition(NSCellImagePosition::ImageOnly);
            btn.setTag(TOOLBAR.iter().position(|n| *n == "panelLibrary").unwrap() as isize);
            unsafe {
                btn.setTarget(Some(target));
                btn.setAction(Some(sel!(act:)));
            }
            btn.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.panelLibrary")));
        }
        "tasks" => {
            let title = shown_task_status
                .map(|t| t.pill())
                .unwrap_or_else(|| item.title().to_string());
            btn.setTitle(&NSString::from_str(&title));
            btn.setImagePosition(if title.is_empty() {
                NSCellImagePosition::ImageOnly
            } else {
                NSCellImagePosition::ImageLeading
            });
            let fallback = if canonical_menu.is_none() {
                item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>()
                    .map(|m| m.menu())
            } else {
                None
            };
            btn.set_click_menu(canonical_menu.or(fallback.as_deref()), false);
            btn.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tasks")));
        }
        _ => {}
    }
    let tip = item
        .toolTip()
        .or_else(|| base.and_then(|b| b.tooltip.clone()))
        .unwrap_or_else(|| item.label());
    btn.setToolTip(Some(&tip));
    btn.setAccessibilityLabel(Some(&item.label()));
    let _ = tokens;
}

#[allow(clippy::too_many_arguments)]
fn apply_toolbar_controls_on_delegate(
    mtm: MainThreadMarker,
    toolbar: &NSToolbar,
    delegate: &ToolbarDelegate,
    target: &Target,
    tokens: &Tokens,
    registry: &ControlStyleRegistry,
    aside: bool,
    selected_tool: &str,
    disabled_tools: &std::collections::BTreeSet<String>,
    timeline_tool: &(&'static str, String),
    shape_variant: &str,
    export_activity: Option<ExportActivity>,
    shown_task_status: Option<&TaskStatus>,
) {
    *delegate.ivars().control_styles.borrow_mut() = registry.clone();

    let compose_mounted =
        |mount: &pm_design::UiComponentMount, existing: &NSView| -> Retained<NSView> {
            let mounted = build_native_component_view(mtm, target, tokens, registry, &mount.component);
            match mount.mode {
                UiMountMode::Replace => mounted,
                UiMountMode::Append => {
                    let stack = toolbar_stack(mtm, f64::from(tokens.space.xs));
                    stack.addArrangedSubview(existing);
                    stack.addArrangedSubview(&mounted);
                    stack.setFrameSize(stack.fittingSize());
                    Retained::into_super(stack)
                }
                UiMountMode::Prepend => {
                    let stack = toolbar_stack(mtm, f64::from(tokens.space.xs));
                    stack.addArrangedSubview(&mounted);
                    stack.addArrangedSubview(existing);
                    stack.setFrameSize(stack.fittingSize());
                    Retained::into_super(stack)
                }
            }
        };

    for item in toolbar.items().to_vec() {
        let name = item.itemIdentifier().to_string();
        // Settings is permanently protected: never hide, restyle, interpose on, or replace it.
        if name.eq_ignore_ascii_case("settings") {
            continue;
        }
        let base = delegate.ivars().baselines.borrow().get(&name).cloned();
        let mount = registry.components.get(&format!("toolbar.{name}"));

        if name == "tools" {
            let resolved = registry.resolve(tokens, "segmented", "toolbar", "toolbar.tools");
            let want_flat = resolved.wants_flat_native_replacement();
            let mapped = target.ivars().tool_segments.borrow().clone();
            let mut item = item;
            let is_flat_item = delegate
                .ivars()
                .flat_menu_items
                .borrow()
                .get("tools")
                .is_some_and(|flat| std::ptr::eq(&*item, &**flat));
            if !is_flat_item {
                delegate
                    .ivars()
                    .stock_menu_items
                    .borrow_mut()
                    .entry("tools".into())
                    .or_insert_with(|| item.clone());
            }
            if want_flat || mount.is_some() {
                let flat_item = {
                    let mut flat_menu_items = delegate.ivars().flat_menu_items.borrow_mut();
                    flat_menu_items
                        .entry("tools".into())
                        .or_insert_with(|| {
                            NSToolbarItem::initWithItemIdentifier(
                                NSToolbarItem::alloc(mtm),
                                &NSString::from_str("tools"),
                            )
                        })
                        .clone()
                };
                if !is_flat_item || !std::ptr::eq(&*item, &*flat_item) {
                    flat_item.setLabel(&item.label());
                    flat_item.setToolTip(item.toolTip().as_deref());
                    flat_item.setHidden(item.isHidden());
                    swap_toolbar_item_in_place(toolbar, delegate, "tools", &flat_item);
                    item = flat_item;
                }
            } else if is_flat_item {
                let stock_item = delegate
                    .ivars()
                    .stock_menu_items
                    .borrow()
                    .get("tools")
                    .cloned();
                if let Some(stock_item) = stock_item {
                    swap_toolbar_item_in_place(toolbar, delegate, "tools", &stock_item);
                    item = stock_item;
                }
            }
            if want_flat {
                let mut flat_slot = delegate.ivars().flat_tools.borrow_mut();
                let flat = flat_slot.get_or_insert_with(|| {
                    let select_menu = delegate.ivars().select_menu.borrow().clone().or_else(|| {
                        delegate.ivars().tool_groups.borrow().as_ref().and_then(|(normal, _)| {
                            mapped
                                .iter()
                                .position(|&m| m == SELECT_SEGMENT as usize)
                                .and_then(|seg| normal.menuForSegment(seg as isize))
                        })
                    });
                    let shape_menu = delegate.ivars().shape_menu.borrow().clone().or_else(|| {
                        delegate.ivars().tool_groups.borrow().as_ref().and_then(|(normal, _)| {
                            mapped
                                .iter()
                                .position(|&m| m == SHAPE_SEGMENT as usize)
                                .and_then(|seg| normal.menuForSegment(seg as isize))
                        })
                    });
                    PMFlatToolsView::new(
                        mtm,
                        delegate.ivars().target.clone(),
                        tokens,
                        &resolved,
                        select_menu.as_deref(),
                        shape_menu.as_deref(),
                    )
                });
                let current_segs: Vec<usize> = flat
                    .ivars()
                    .normal_buttons
                    .borrow()
                    .iter()
                    .map(|(idx, _)| *idx)
                    .collect();
                if current_segs != mapped {
                    flat.rebuild_normal_buttons(&mapped);
                }
                flat.apply_resolved_style(&resolved, tokens);
                flat.sync_timeline_tool(timeline_tool.0, &timeline_tool.1);
                flat.sync_shape_variant(shape_variant);
                flat.sync_enabled(disabled_tools);
                flat.sync_selection(selected_tool);
                let flat_view: Retained<NSView> = Retained::into_super(flat.clone());
                drop(flat_slot);
                item.setBordered(false);
                if let Some(mount) = mount {
                    let composed = compose_mounted(mount, &flat_view);
                    item.setView(Some(&composed));
                } else {
                    item.setView(Some(&flat_view));
                }
            } else if let Some(mount) = mount {
                let fallback_view = delegate
                    .ivars()
                    .tool_groups
                    .borrow()
                    .as_ref()
                    .map(|(normal, vector)| {
                        let is_vec = VECTOR_TOOLS.iter().any(|(c, _, _)| *c == selected_tool);
                        if is_vec {
                            Retained::into_super(vector.clone())
                        } else {
                            Retained::into_super(Retained::into_super(Retained::into_super(
                                normal.clone(),
                            )))
                        }
                    });
                let composed = match &fallback_view {
                    Some(v) => compose_mounted(mount, v),
                    None => build_native_component_view(mtm, target, tokens, registry, &mount.component),
                };
                item.setBordered(false);
                item.setView(Some(&composed));
            } else if let Some((normal, vector)) = delegate.ivars().tool_groups.borrow().clone() {
                let is_vec = VECTOR_TOOLS.iter().any(|(c, _, _)| *c == selected_tool);
                let shown: &NSView = if is_vec { &vector } else { &normal };
                if item
                    .view()
                    .is_none_or(|current| !std::ptr::eq(&*current, shown))
                {
                    item.setView(Some(shown));
                }
                shown.setNeedsLayout(true);
                shown.setNeedsDisplay(true);
            }
            let mod_hidden = toolbar_hidden(&delegate.ivars().mods.borrow(), "tools");
            item.setHidden(aside || mod_hidden || resolved.hidden);
            continue;
        }

        if matches!(
            name.as_str(),
            "add" | "export" | "panelLibrary" | "tasks"
        ) {
            let class = if name == "add" { "menuButton" } else { "button" };
            let resolved = registry.resolve(tokens, class, "toolbar", &format!("toolbar.{name}"));
            let mut item = item;
            if matches!(name.as_str(), "add" | "tasks" | "export" | "panelLibrary") {
                let is_stock_item = if matches!(name.as_str(), "export" | "panelLibrary") {
                    !delegate
                        .ivars()
                        .flat_menu_items
                        .borrow()
                        .get(&name)
                        .is_some_and(|fi| std::ptr::eq(&*item, &**fi))
                } else {
                    item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>()
                        .is_some()
                };
                if is_stock_item {
                    delegate
                        .ivars()
                        .stock_menu_items
                        .borrow_mut()
                        .entry(name.clone())
                        .or_insert_with(|| item.clone());
                }
                if resolved.wants_flat_native_replacement() || mount.is_some() {
                    let flat_item = {
                        let mut flat_menu_items = delegate.ivars().flat_menu_items.borrow_mut();
                        flat_menu_items
                            .entry(name.clone())
                            .or_insert_with(|| {
                                NSToolbarItem::initWithItemIdentifier(
                                    NSToolbarItem::alloc(mtm),
                                    &NSString::from_str(&name),
                                )
                            })
                            .clone()
                    };
                    if is_stock_item || !std::ptr::eq(&*item, &*flat_item) {
                        flat_item.setLabel(&item.label());
                        flat_item.setTitle(&item.title());
                        flat_item.setToolTip(item.toolTip().as_deref());
                        flat_item.setImage(item.image().as_deref());
                        flat_item.setHidden(item.isHidden());
                        swap_toolbar_item_in_place(toolbar, delegate, &name, &flat_item);
                        item = flat_item;
                    }
                } else if !is_stock_item {
                    let stock_item = delegate
                        .ivars()
                        .stock_menu_items
                        .borrow()
                        .get(&name)
                        .cloned();
                    if let Some(stock_item) = stock_item {
                        swap_toolbar_item_in_place(toolbar, delegate, &name, &stock_item);
                        item = stock_item;
                    }
                }
            }
            if resolved.wants_flat_native_replacement() {
                let mut flat_items = delegate.ivars().flat_items.borrow_mut();
                let btn = flat_items
                    .entry(name.clone())
                    .or_insert_with(|| PMFlatToolbarButton::new(mtm, tokens, &resolved))
                    .clone();
                drop(flat_items);
                let canonical_menu = match name.as_str() {
                    "add" => delegate.ivars().add_menu.borrow().clone(),
                    "tasks" => delegate.ivars().tasks_menu.borrow().clone(),
                    _ => None,
                };
                sync_flat_button_from_toolbar_item(
                    &btn,
                    &name,
                    &item,
                    base.as_ref(),
                    tokens,
                    target,
                    export_activity,
                    shown_task_status,
                    canonical_menu.as_deref(),
                );
                btn.apply_resolved_style(&resolved, tokens);
                let btn_view: Retained<NSView> =
                    Retained::into_super(Retained::into_super(Retained::into_super(btn)));
                item.setBordered(false);
                item.setStyle(NSToolbarItemStyle::Plain);
                item.setBackgroundTintColor(None);
                if let Some(mount) = mount {
                    let composed = compose_mounted(mount, &btn_view);
                    item.setView(Some(&composed));
                } else if flat_button_in(item.view().as_deref())
                    .is_none_or(|b| !std::ptr::eq(Retained::as_ptr(&b).cast::<NSView>(), Retained::as_ptr(&btn_view)))
                {
                    // Held at its own height: the toolbar stretches an item's
                    // view to the bar, which made a square button a tall box.
                    item.setView(Some(&centered_toolbar_view(mtm, &btn_view)));
                }
            } else if let Some(mount) = mount {
                if let Some(b) = &base {
                    if b.bordered {
                        if item.view().is_some() {
                            item.setView(None);
                        }
                        item.setBordered(true);
                    } else {
                        item.setView(b.view.as_deref());
                        item.setBordered(false);
                    }
                    item.setStyle(b.style);
                    item.setBackgroundTintColor(b.background_tint_color.as_deref());
                }
                let mounted = if mount.mode == UiMountMode::Replace {
                    build_native_component_view(mtm, target, tokens, registry, &mount.component)
                } else if let Some(existing) = item.view() {
                    compose_mounted(mount, &existing)
                } else {
                    build_native_component_view(mtm, target, tokens, registry, &mount.component)
                };
                item.setBordered(false);
                item.setStyle(NSToolbarItemStyle::Plain);
                item.setBackgroundTintColor(None);
                item.setView(Some(&mounted));
            } else if let Some(b) = &base {
                if b.bordered {
                    if item.view().is_some() {
                        item.setView(None);
                    }
                    item.setBordered(true);
                    // The stock Add and Tasks items are menu-only. Giving
                    // NSMenuToolbarItem a separate action turns the compact
                    // control into a split button, so even resetting styles
                    // used to leave a visually different native toolbar.
                    if item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>().is_some() {
                        unsafe {
                            item.setAction(None);
                            item.setTarget(None);
                        }
                    } else if let Some(tag) = TOOLBAR.iter().position(|n| *n == name.as_str()) {
                        unsafe {
                            item.setTarget(Some(target));
                            item.setAction(Some(sel!(act:)));
                        }
                        item.setTag(tag as isize);
                    }
                    item.setEnabled(!resolved.disabled);
                } else {
                    item.setView(b.view.as_deref());
                    item.setBordered(false);
                }
                item.setStyle(b.style);
                if name == "export" {
                    item.setBackgroundTintColor(Some(&native_color(tokens.colors.accent)));
                    if export_activity.is_none() {
                        item.setTitle(&b.title);
                        item.setImage(b.image.as_deref());
                        item.setToolTip(b.tooltip.as_deref());
                    }
                } else {
                    item.setBackgroundTintColor(b.background_tint_color.as_deref());
                }
            }
            if resolved.hidden {
                item.setHidden(true);
            }
            continue;
        }

        if name == "agent" {
            let resolved = registry.resolve(tokens, "button", "toolbar", "toolbar.agent");
            if let Some(mount) = mount {
                let composed = match base.as_ref().and_then(|b| b.view.as_ref()) {
                    Some(v) => compose_mounted(mount, v),
                    None => build_native_component_view(mtm, target, tokens, registry, &mount.component),
                };
                item.setBordered(false);
                item.setView(Some(&composed));
            } else {
                if let Some(b) = &base {
                    item.setView(b.view.as_deref());
                    item.setBordered(b.bordered);
                }
                if let Some(btn) = item.view().and_then(|v| v.downcast::<AgentButton>().ok()) {
                    btn.apply_control_style(&resolved);
                }
            }
            if resolved.hidden {
                item.setHidden(true);
            }
            continue;
        }

        if !TOOLBAR_ORDER.contains(&name.as_str()) && base.is_some() {
            let base = base.as_ref().unwrap();
            if let Some(mount) = mount {
                let mounted = if mount.mode == UiMountMode::Replace {
                    build_native_component_view(mtm, target, tokens, registry, &mount.component)
                } else if let Some(existing) = base.view.as_ref() {
                    compose_mounted(mount, existing)
                } else {
                    build_native_component_view(mtm, target, tokens, registry, &mount.component)
                };
                item.setView(Some(&mounted));
                item.setBordered(false);
            } else {
                item.setView(base.view.as_deref());
                item.setBordered(base.bordered);
            }
            let resolved = registry.resolve(tokens, "button", "toolbar", &format!("toolbar.{name}"));
            item.setHidden(resolved.hidden);
            continue;
        }

        if name == "title" {
            let tab_style = resolve_tab_style(tokens, registry);
            delegate.ivars().home.set_control_style(
                tab_style
                    .wants_flat_native_replacement()
                    .then_some(tab_style.clone()),
            );
            if let Some(mount) = mount {
                let composed = compose_mounted(mount, &delegate.ivars().tabs);
                item.setBordered(false);
                item.setView(Some(&composed));
            } else if let Some(b) = &base {
                item.setView(b.view.as_deref());
                item.setBordered(b.bordered);
            }
            if tab_style.hidden {
                item.setHidden(true);
            }
        }
    }
}

impl ToolbarDelegate {
    fn new(mtm: MainThreadMarker, target: Retained<Target>, tokens: Tokens) -> Retained<Self> {
        unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars({
                    let tabs: Retained<TabStrip> =
                        msg_send![super(TabStrip::alloc(mtm).set_ivars(())), initWithFrame: NSRect::ZERO];
                    let tabs: Retained<NSView> = Retained::into_super(tabs);
                    let tabs_width = tabs.widthAnchor().constraintEqualToConstant(TAB_MIN);
                    tabs_width.setActive(true);
                    tabs.heightAnchor()
                        .constraintEqualToConstant(tokens.metrics.control as f64)
                        .setActive(true);
                    // Home is the strip's first cell: a glyph button in
                    // a cell that draws the same fill as a tab.
                    let home = NSButton::buttonWithImage_target_action(
                        &toolbar_symbol("house", "Projects", &tokens),
                        Some(&target),
                        Some(sel!(act:)),
                        mtm,
                    );
                    home.setBordered(false);
                    home.setFocusRingType(NSFocusRingType::None);
                    home.setButtonType(NSButtonType::MomentaryChange);
                    home.setTag(TOOLBAR.iter().position(|n| *n == "home").unwrap() as isize);
                    home.setToolTip(Some(&NSString::from_str("Projects")));
                    home.setAccessibilityLabel(Some(&NSString::from_str("Projects")));
                    let height = tokens.metrics.control as f64;
                    let square = NSRect::new(NSPoint::ZERO, NSSize::new(height, height));
                    home.setFrame(square);
                    let home_cell = TabView::new(
                        mtm,
                        square,
                        Retained::into_super(Retained::into_super(home.clone())),
                        None,
                        None,
                        false,
                        false,
                        false,
                    );
                    home_cell.addSubview(&home);
                    home_cell.restyle();
                    ToolbarState {
                        target,
                        tabs,
                        tabs_width,
                        home: home_cell,
                        tokens,
                        items: RefCell::default(),
                        baselines: RefCell::default(),
                        mods: RefCell::default(),
                        tool_groups: RefCell::default(),
                        select_menu: RefCell::default(),
                        shape_menu: RefCell::default(),
                        variant_menus: RefCell::default(),
                        flat_tools: RefCell::default(),
                        flat_items: RefCell::default(),
                        add_menu: RefCell::default(),
                        tasks_menu: RefCell::default(),
                        stock_menu_items: RefCell::default(),
                        flat_menu_items: RefCell::default(),
                        control_styles: RefCell::default(),
                    }
                })),
                init
            ]
        }
    }
    fn make_cached(&self, id: &NSString) -> Option<Retained<NSToolbarItem>> {
        let name = id.to_string();
        if let Some(item) = self.ivars().items.borrow().get(&name) {
            return Some(item.clone());
        }
        let declared = self.ivars().target.ivars().toolbar_declaration.borrow().as_ref()
            .and_then(|items| items.iter().find(|item| toolbar_source::custom(item) && toolbar_source::native_id(item) == name))
            .cloned();
        let item = if let Some(desc) = &declared { toolbar_source::make(self, id, desc) } else { self.make(id)? };
        if declared.is_some() || TOOLBAR_ORDER.contains(&name.as_str()) {
            self.ivars()
                .baselines
                .borrow_mut()
                .insert(name.clone(), ToolbarAppearance::read(&item));
        }
        if declared.is_some() || TOOLBAR_ORDER.contains(&name.as_str())
            || EXT_TOOLBAR_ZONES.iter().any(|(strip, _)| *strip == name)
            || name == "agentPresence"
        {
            self.ivars().items.borrow_mut().insert(name, item.clone());
        }
        Some(item)
    }
    fn make(&self, id: &NSString) -> Option<Retained<NSToolbarItem>> {
        let mtm = self.mtm();
        let t = &self.ivars().tokens;
        let target = &self.ivars().target;
        let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm), id);
        let name = id.to_string();
        if name == "tools" {
            let control = SegmentedControl::new(mtm, NSControlSize::Regular, STOCK_TOOLS);
            unsafe {
                control.setTarget(Some(target));
                control.setAction(Some(sel!(tool:)));
            }
            for i in 0..STOCK_TOOLS as isize {
                show_tool_segment(&control, i, i, t);
            }
            control.setSelectedSegment(0);
            control.setAccessibilityLabel(Some(&NSString::from_str("Tools")));
            control.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tools")));
            // Holding the Shape segment lists its variants.
            let menu = NSMenu::new(mtm);
            for (variant, label, glyph) in SHAPES {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(label),
                        Some(sel!(shapeVariant:)),
                        &NSString::from_str(""),
                    )
                };
                unsafe {
                    item.setRepresentedObject(Some(&NSString::from_str(variant)));
                    item.setTarget(Some(target));
                }
                item.setImage(Some(&menu_symbol(glyph, label)));
                item.setState(if variant == "rect" {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                menu.addItem(&item);
            }
            control.set_variants(SHAPE_SEGMENT, &menu);
            self.ivars().variant_menus.borrow_mut().push((SHAPE_SEGMENT, menu.clone()));
            *self.ivars().shape_menu.borrow_mut() = Some(menu);
            // Holding Select lists the timeline's edit tools, with their keys
            // shown (the timeline answers them; the menu never matches them).
            let menu = NSMenu::new(mtm);
            for (command, label, key, glyph, tip) in menu::TIMELINE_TOOLS {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(label),
                        Some(sel!(timelineTool:)),
                        &NSString::from_str(&key.to_lowercase()),
                    )
                };
                item.setKeyEquivalentModifierMask(NSEventModifierFlags(0));
                unsafe {
                    item.setRepresentedObject(Some(&NSString::from_str(command)));
                    item.setTarget(Some(target));
                }
                item.setImage(Some(&menu_symbol(glyph, label)));
                if !tip.is_empty() {
                    item.setToolTip(Some(&NSString::from_str(tip)));
                }
                item.setState(if glyph == "cursorarrow" {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                menu.addItem(&item);
            }
            let delegate = MenuDelegate::new(mtm, MenuKind::DisplayOnly);
            menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            TOOLBAR_MENU_DELEGATES.with(|v| v.borrow_mut().push(delegate));
            control.set_variants(SELECT_SEGMENT, &menu);
            self.ivars().variant_menus.borrow_mut().push((SELECT_SEGMENT, menu.clone()));
            *self.ivars().select_menu.borrow_mut() = Some(menu);
            control.sizeToFit();
            let vector = SegmentedControl::new(mtm, NSControlSize::Regular, VECTOR_TOOLS.len());
            unsafe {
                vector.setTarget(Some(target));
                vector.setAction(Some(sel!(vectorTool:)));
            }
            vector.setAccessibilityLabel(Some(&NSString::from_str("Vector Tools")));
            vector.setSelectedSegmentBezelColor(Some(&native_color(t.colors.accent_wash)));
            for (index, (_, glyph, label)) in VECTOR_TOOLS.iter().enumerate() {
                let index = index as isize;
                vector.set_segment_image(index, &toolbar_symbol(glyph, label, t), label);
                vector.setToolTip_forSegment(Some(&NSString::from_str(label)), index);
                vector.setWidth_forSegment(TOOL_SEGMENT, index);
                vector.setImageScaling_forSegment(NSImageScaling::ScaleNone, index);
            }
            vector.sizeToFit();
            let done = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Done"), Some(target), Some(sel!(vectorDone:)), mtm,
                )
            };
            done.setBezelStyle(NSBezelStyle::Toolbar);
            done.setBezelColor(Some(&native_color(t.colors.accent)));
            done.sizeToFit();
            let group = toolbar_stack(mtm, t.space.xs as f64);
            group.addArrangedSubview(&vector);
            group.addArrangedSubview(&done);
            group.setFrameSize(group.fittingSize());
            item.setView(Some(&*control));
            *self.ivars().tool_groups.borrow_mut() = Some((control, group));
            item.setLabel(&NSString::from_str("Tools"));
            return Some(item);
        }
        if name == "agentPresence" {
            let view = CoeditPresence::new(mtm, target, t);
            item.setView(Some(&view));
            item.setLabel(&NSString::from_str("Agent presence"));
            item.setAutovalidates(false);
            return Some(item);
        }
        if EXT_TOOLBAR_ZONES.iter().any(|(id, _)| *id == name) {
            let stack = NSStackView::new(mtm);
            stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
            stack.setSpacing(4.0);
            stack.setAlignment(NSLayoutAttribute::CenterY);
            // The last strip keeps clear of the Settings item after it.
            if name == "extToolbarTrailing" {
                stack.setEdgeInsets(NSEdgeInsets { top: 0., left: 0., bottom: 0., right: 8. });
            }
            item.setView(Some(&stack));
            item.setLabel(&NSString::from_str("Extensions"));
            item.setAutovalidates(false);
            return Some(item);
        }
        if name == "add" {
            let item = objc2_app_kit::NSMenuToolbarItem::initWithItemIdentifier(
                objc2_app_kit::NSMenuToolbarItem::alloc(mtm),
                id,
            );
            let menu = NSMenu::new(mtm);
            // Rows follow the document state (`enable_tools`), not a responder.
            menu.setAutoenablesItems(false);
            for (command, label) in ADD {
                if command.is_empty() {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    continue;
                }
                let row = named_item(mtm, label, command);
                unsafe { row.setTarget(Some(target)) };
                menu.addItem(&row);
            }
            for (command, label) in ADD_3D {
                if command.is_empty() {
                    let sep = NSMenuItem::separatorItem(mtm);
                    sep.setTag(ADD_3D_TAG);
                    sep.setHidden(true);
                    menu.addItem(&sep);
                    continue;
                }
                let row = named_item(mtm, label, command);
                row.setTag(ADD_3D_TAG);
                row.setHidden(true);
                unsafe { row.setTarget(Some(target)) };
                menu.addItem(&row);
            }
            item.setMenu(&menu);
            item.setShowsIndicator(true);
            item.setImage(Some(&toolbar_symbol("plus", "Add", t)));
            item.setBordered(true);
            item.setLabel(&NSString::from_str("Add"));
            item.setToolTip(Some(&NSString::from_str("Add Layer or Media")));
            *self.ivars().add_menu.borrow_mut() = Some(menu);
            let item: Retained<NSToolbarItem> = Retained::into_super(item);
            self.ivars()
                .stock_menu_items
                .borrow_mut()
                .insert(name, item.clone());
            return Some(item);
        }
        if name == "tasks" {
            // v1's task pill: a ring and the share done while media
            // imports, its menu the detail and Cancel. Hidden until a task
            // runs (`Host::set_task`).
            let item = objc2_app_kit::NSMenuToolbarItem::initWithItemIdentifier(
                objc2_app_kit::NSMenuToolbarItem::alloc(mtm),
                id,
            );
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            item.setMenu(&menu);
            item.setShowsIndicator(false);
            item.setImage(Some(&task_toolbar_image(&TaskStatus::default(), 0., t)));
            item.setBordered(true);
            item.setLabel(&NSString::from_str("Tasks"));
            item.setHidden(true);
            *self.ivars().tasks_menu.borrow_mut() = Some(menu);
            let item: Retained<NSToolbarItem> = Retained::into_super(item);
            self.ivars()
                .stock_menu_items
                .borrow_mut()
                .insert(name, item.clone());
            return Some(item);
        }
        if name == "title" {
            // Home and the open projects, as v1 had them in its title bar:
            // quiet cells straight on the bar, so the item is unbordered
            // (the system gives it no glass).
            item.setView(Some(&self.ivars().tabs));
            item.setBordered(false);
            item.setLabel(&NSString::from_str("Projects"));
            return Some(item);
        }
        if name == "agent" {
            let button = AgentButton::new(mtm, target.clone(), t.clone());
            item.setView(Some(&button));
            item.setBordered(false);
            item.setLabel(&NSString::from_str("Agent"));
            item.setHidden(true);
            return Some(item);
        }
        // Every other item is a plain bordered toolbar item (an image, or an
        // image and title for Export): the system draws its glass, spaces
        // it and sizes it. Export is the bar's one prominent item, tinted
        // with the accent.
        let &(_, sym, label) = TOOLBAR_BUTTONS.iter().find(|(n, ..)| *n == name.as_str())?;
        item.setImage(Some(&toolbar_symbol(sym, label, t)));
        unsafe {
            item.setTarget(Some(target));
            item.setAction(Some(sel!(act:)));
        }
        item.setTag(TOOLBAR.iter().position(|n| *n == name).unwrap() as isize);
        item.setBordered(true);
        item.setLabel(&NSString::from_str(label));
        item.setToolTip(Some(&NSString::from_str(label)));
        if name == "settings" {
            item.setVisibilityPriority(NSToolbarItemVisibilityPriorityHigh);
        }
        if name == "export" {
            item.setTitle(&NSString::from_str(label));
            item.setStyle(NSToolbarItemStyle::Prominent);
            item.setBackgroundTintColor(Some(&native_color(t.colors.accent)));
        }
        Some(item)
    }
}

#[path = "agent_launcher_native.rs"]
mod launcher_native;
use launcher_native::AgentButton;
fn agent_launcher_item(toolbar: &NSToolbar) -> Option<Retained<NSToolbarItem>> {
    toolbar
        .items()
        .iter()
        .find(|item| item.itemIdentifier().to_string() == "agent")
}

fn agent_launcher_button(toolbar: &NSToolbar) -> Option<Retained<AgentButton>> {
    agent_launcher_item(toolbar)?.view()?.downcast().ok()
}

impl Host {
    /// Applies developer-level control styling, Liquid Glass overrides, and
    /// sanctioned AppKit toolbar component mounts across this window's native
    /// surfaces while leaving Settings permanently untouched.
    pub fn apply_control_styles(&mut self, registry: &pm_design::ControlStyleRegistry) {
        self.unbound_controls = registry.clone();
        let bound = bind_panel_state(registry, &self.open_panels);
        self.apply_control_styles_inner(&bound, false);
    }

    /// The panels docked in the window now: toolbar controls bound to them
    /// (`stateKey: "panels.<id>"`) light as Final Cut's Browser, Timeline and
    /// Inspector switches do. Rebuilds only when the set changes.
    pub fn set_open_panels(&mut self, open: std::collections::BTreeSet<String>) {
        if self.open_panels == open {
            return;
        }
        self.open_panels = open;
        let bound = bind_panel_state(&self.unbound_controls, &self.open_panels);
        self.apply_control_styles_inner(&bound, false);
        if self.ext_toolbar_items.iter().any(|i| i.state_key.is_some()) {
            self.sync_toolbar_items();
        }
    }

    fn apply_control_styles_inner(
        &mut self,
        registry: &pm_design::ControlStyleRegistry,
        force: bool,
    ) {
        if !force && self.control_styles == *registry {
            return;
        }
        self.control_styles = registry.clone();

        // 1. App-owned Liquid Glass surfaces: backdrop, sidebar, palette, field menu.
        apply_ground_with_controls(
            &self.window,
            &self.backdrop,
            &self.tokens,
            self.is_fullscreen(),
            registry,
        );
        if let Some(view) = self.sidebar.borrow_mut().take() {
            view.removeFromSuperview();
        }
        self.sync_sidebar();
        self.palette.borrow_mut().update_controls(registry);
        self.fields.borrow_mut().update_controls(registry);

        // 2. Native toolbar items (excluding Settings completely) and mounted components.
        let mtm = self._target.mtm();
        let selected_tool = self.selected_tool.borrow().clone();
        let disabled_tools = self.disabled_tools.borrow().clone();
        let timeline_tool = self.timeline_tool.borrow().clone();
        let shape_variant = self.shape_variant.borrow().clone();
        apply_toolbar_controls_on_delegate(
            mtm,
            &self._toolbar,
            &self._delegate,
            &self._target,
            &self.tokens,
            registry,
            self.aside(),
            &selected_tool,
            &disabled_tools,
            &timeline_tool,
            &shape_variant,
            self.export_activity,
            self.shown_task_status.as_ref(),
        );

        // Re-sync dynamic item state (mods, tabs, panelLibrary, agent, extension zones).
        for item in self._toolbar.items().to_vec() {
            let name = item.itemIdentifier().to_string();
            if name.eq_ignore_ascii_case("settings") {
                continue;
            }
            if registry.components.contains_key(&format!("toolbar.{name}")) {
                continue;
            }
            if name == "export" && self.export_activity.is_some() {
                continue;
            }
            self.apply_toolbar_appearance(&item);
        }
        self.sync_panel_library();
        self.sync_agent_button();
        self.sync_toolbar_items();
        self.sync_toolbar_glass_visibility();
        self.tabs_shown.borrow_mut().1 = -1.0;
        self.sync_tabs();
    }

    /// On macOS 26+, `NSToolbar` hosts Liquid Glass capsules via leaf
    /// `_NSCoreHostingView<NSGlassEffectView|NSGlassEffectContainerView>` views.
    /// When a mod/agent requests flat chrome or hides `glass.toolbar`, hide those
    /// glass-rendering leaf views directly instead of overlaying shrunken flat
    /// controls on top of a visible glass pill — while leaving every toolbar
    /// button, icon, title, and Settings gear 100% visible and interactive.
    fn toolbar_wants_glass_hidden(&self) -> bool {
        if self.control_styles.is_empty() {
            return false;
        }
        let t = &self.tokens;
        let glass_tb = self
            .control_styles
            .resolve(t, "card", "toolbar", "glass.toolbar");
        if glass_tb.hidden || glass_tb.wants_flat_native_replacement() {
            return true;
        }
        let ext_tb = self
            .control_styles
            .resolve(t, "button", "toolbar", "toolbar.ext");
        if ext_tb.wants_flat_native_replacement() {
            return true;
        }
        let tools_tb = self
            .control_styles
            .resolve(t, "segmented", "toolbar", "toolbar.tools");
        tools_tb.wants_flat_native_replacement()
    }

    fn sync_toolbar_glass_visibility(&self) {
        let hide = self.toolbar_wants_glass_hidden();
        let Some(content) = self.window.contentView() else {
            return;
        };
        let Some(root) = (unsafe { content.superview() }) else {
            return;
        };
        if !hide {
            root.layoutSubtreeIfNeeded();
        }
        fn subviews_all(view: &NSView) -> Vec<Retained<NSView>> {
            let mut out = Vec::new();
            for sub in view.subviews().to_vec() {
                out.extend(subviews_all(&sub));
                out.push(sub);
            }
            out
        }
        fn walk(view: &NSView, in_toolbar: bool, hide: bool) {
            let cls = objc2::runtime::AnyObject::class(view)
                .name()
                .to_string_lossy();
            let tb = in_toolbar || cls.contains("NSToolbarView");
            let subviews = view.subviews();
            let is_glass =
                cls.contains("NSGlassEffectView") || cls.contains("NSGlassEffectContainerView");
            // A group's capsule, and the glass AppKit builds inside it, stay.
            if view
                .identifier()
                .is_some_and(|id| id.to_string() == "pm.toolbar.group")
            {
                return;
            }
            // A bordered item's platter stays: AppKit draws the item (the
            // protected Settings gear) through it, so hiding its glass hid
            // the gear. Items restyled flat are unbordered and have none.
            if cls.contains("NSToolbarPlatterView") {
                if !hide {
                    for sub in subviews_all(view) {
                        if sub.isHidden() {
                            sub.setHidden(false);
                        }
                    }
                }
                return;
            }
            // The bar's own glass renderer stays: on macOS 26 and later it
            // draws the bordered items' platters with the items inside them,
            // so hiding it took the Settings gear off the bar.
            let renderer = cls.contains("NSCoreHostingView") && cls.contains("NSGlassEffectContainerView");
            if tb && is_glass && !renderer {
                if hide {
                    if subviews.is_empty() {
                        view.setHidden(true);
                        return;
                    }
                } else if view.isHidden() {
                    view.setHidden(false);
                    view.setNeedsDisplay(true);
                }
            }
            for sub in subviews.to_vec() {
                walk(&sub, tb, hide);
            }
        }
        walk(&root, false, hide);
    }

    pub fn set_export_progress(&mut self, activity: Option<ExportActivity>) {
        let previous = self.export_activity;
        if previous == activity {
            return;
        }
        let Some(item) = self._delegate.make_cached(objc2_foundation::ns_string!("export")) else {
            return;
        };
        self.export_activity = activity;
        // While a storyboard shows, Create Project holds the place; the
        // export's progress shows again with the project (`sync_export_slot`).
        if self.storyboard_shown() {
            return;
        }
        if let Some(activity) = activity {
            let title = activity.title();
            if previous.map(ExportActivity::title).as_deref() != Some(title.as_str()) {
                item.setTitle(&NSString::from_str(&title));
            }
            item.setToolTip(Some(&NSString::from_str(&activity.tooltip())));
            if previous.map(|state| state.percent) != Some(activity.percent) {
                item.setImage(Some(&export_progress_image(activity.percent)));
            }
            if let Some(btn) = self._delegate.ivars().flat_items.borrow().get("export").cloned() {
                let base = self._delegate.ivars().baselines.borrow().get("export").cloned();
                sync_flat_button_from_toolbar_item(
                    &btn,
                    "export",
                    &item,
                    base.as_ref(),
                    &self.tokens,
                    &self._target,
                    Some(activity),
                    None,
                    None,
                );
                btn.update_metrics();
                btn.paint_layer();
            }
        } else {
            self.apply_toolbar_appearance(&item);
        }
    }

    pub fn set_agent_launcher(&mut self, snapshot: crate::agent_launcher::Snapshot) {
        if let Some(button) = agent_launcher_button(&self._toolbar) {
            button.publish(snapshot, self.tokens.clone());
        }
    }

    pub fn set_agent_button_context(&self, has_project: bool, panel_visible: bool) {
        let context = (has_project, panel_visible);
        if self.agent_button_context.replace(context) != context {
            self.sync_agent_button();
        }
    }

    fn sync_agent_button(&self) {
        let (has_project, panel_visible) = self.agent_button_context.get();
        let show = crate::agent_launcher::show_agent_button(
            has_project && !self.aside(),
            panel_visible,
        );
        if let Some(item) = agent_launcher_item(&self._toolbar) {
            item.setHidden(!show || toolbar_hidden(&self._delegate.ivars().mods.borrow(), "agent"));
        }
    }

    /// Called on publication, retirement, or failure of the toolbar realm.
    /// Changing a declaration never replaces the window or its native toolbar.
    pub fn set_toolbar_declaration(&mut self, declaration: Option<Vec<serde_json::Value>>) {
        let old = self._target.ivars().toolbar_declaration.replace(declaration.clone());
        if old == declaration { return; }
        let default_layout = |items: Option<&[serde_json::Value]>| {
            toolbar_source::order(items).iter().map(String::as_str).eq(TOOLBAR_ORDER)
                && items.is_none_or(|items| items.iter().all(|item| {
                    item.as_object().is_some_and(|fields| fields.keys().all(|key| matches!(key.as_str(), "id" | "kind" | "placement" | "centered")))
                }) && items.iter().filter(|item| item["centered"].as_bool().unwrap_or(item["placement"] == "center"))
                    .map(toolbar_source::native_id).eq(["tools"]))
        };
        // The shipped declaration is identical to the fallback: don't touch
        // any live AppKit item or selection when it first arrives.
        if default_layout(old.as_deref()) && default_layout(declaration.as_deref()) { return; }

        // Remove only custom items that changed; native items retain their
        // original views, menu targets, state, and AppKit identity.
        if let Some(old) = &old {
            for desc in old.iter().filter(|item| !toolbar_source::custom(item) && (item.get("enabled").is_some() || item.get("enabledWhen").is_some())) {
                if let Some(item) = self._delegate.ivars().items.borrow().get(toolbar_source::native_id(desc)) {
                    item.setEnabled(true);
                }
            }
            for desc in old.iter().filter(|item| toolbar_source::custom(item)) {
                if declaration.as_ref().is_some_and(|new| new.contains(desc)) { continue; }
                let id = toolbar_source::native_id(desc);
                if let Some(index) = self._toolbar.items().iter().position(|i| i.itemIdentifier().to_string() == id) {
                    self._toolbar.removeItemAtIndex(index as isize);
                }
                self._delegate.ivars().items.borrow_mut().remove(id);
                self._delegate.ivars().baselines.borrow_mut().remove(id);
            }
        }

        self.sync_toolbar_mods();
        self.sync_toolbar_items();
        self.sync_toolbar_centering();
        for item in self._toolbar.items().to_vec() {
            self.apply_toolbar_appearance(&item);
        }
        // A source fork may have omitted cached native items while the
        // control registry was reset. Reapply even an empty registry now
        // that those items are mounted again so their stock glass returns.
        let registry = self.control_styles.clone();
        self.apply_control_styles_inner(&registry, true);
        toolbar_source::sync(self);
        self.update_task_pill();
        self.paint_agent_status(self.agent_status.clone(), true);
        self.tabs_shown.borrow_mut().1 = -1.;
        self.sync_tabs();
    }

    /// Actual native visibility from the toolbar after override/context/overflow.
    pub fn interface_toolbar_visibility(&self) -> std::collections::BTreeMap<String, bool> {
        self._toolbar.items().iter().map(|item| {
            (item.itemIdentifier().to_string(), self._toolbar.isVisible() && item.isVisible())
        }).collect()
    }

    /// Custom-view bounds in window points (top-left origin); native items
    /// with no accessible view return no rectangle rather than guessed bounds.
    pub fn interface_toolbar_bounds(&self) -> std::collections::BTreeMap<String, serde_json::Value> {
        let height = self.window.frame().size.height;
        self._toolbar.items().iter().filter_map(|item| {
            if !self._toolbar.isVisible() || !item.isVisible() { return None; }
            let view = item.view()?;
            let r = view.convertRect_toView(view.bounds(), None);
            Some((item.itemIdentifier().to_string(),
                serde_json::json!({"x":r.origin.x,"y":height-r.origin.y-r.size.height,"w":r.size.width,"h":r.size.height})))
        }).collect()
    }

    fn declared_toolbar_order(&self) -> Vec<String> {
        toolbar_source::order(self._target.ivars().toolbar_declaration.borrow().as_deref())
    }

    pub fn set_extension_toolbar(&mut self, items: &[ExtensionToolbarItem]) {
        self.ext_toolbar_items = items.to_vec();
        self.sync_toolbar_items();
    }

    fn ext_toolbar_item_hidden(&self, entry: &ExtensionToolbarItem, strip: &str) -> bool {
        if self.hide_extension_items {
            return true;
        }
        let zone_target = format!("toolbar.{}", entry.zone);
        let item_target = format!("toolbar.{}", entry.id);
        self.control_toolbar_hidden.iter().any(|h| {
            let h = h.trim();
            h.eq_ignore_ascii_case("toolbar.ext")
                || h.eq_ignore_ascii_case("extensions")
                || h.eq_ignore_ascii_case(strip)
                || h.eq_ignore_ascii_case(&zone_target)
                || h.eq_ignore_ascii_case(&entry.id)
                || h.eq_ignore_ascii_case(&item_target)
        })
    }

    fn sync_toolbar_items(&self) {
        for (strip, zone) in EXT_TOOLBAR_ZONES {
            let combined: Vec<ExtensionToolbarItem> = self
                .ext_toolbar_items
                .iter()
                .filter(|item| item.zone == zone && !self.ext_toolbar_item_hidden(item, strip))
                .cloned()
                .chain(
                    self.control_toolbar_items
                        .iter()
                        .filter(|item| item.zone == zone)
                        .cloned(),
                )
                .collect();
            let mut entries: Vec<_> = combined.iter().collect();
            entries.sort_by_key(|item| item.order);
            self.set_extension_toolbar_zone(strip, &entries);
        }
        self.order_extension_toolbar();
        self.sync_toolbar_glass_visibility();
    }

    fn set_extension_toolbar_zone(&self, strip: &str, items: &[&ExtensionToolbarItem]) {
        let mtm = self._target.mtm();
        let toolbar = &self._toolbar;
        let zone_name = EXT_TOOLBAR_ZONES
            .iter()
            .find(|(s, _)| *s == strip)
            .map(|(_, z)| *z)
            .unwrap_or("");
        let mounts = zone_component_mounts(&self.control_styles, zone_name);
        let has_replace = mounts.iter().any(|m| m.mode == UiMountMode::Replace);
        let existing = toolbar
            .items()
            .iter()
            .position(|i| i.itemIdentifier().to_string() == strip);
        if items.is_empty() && mounts.is_empty() {
            if let Some(index) = existing {
                toolbar.removeItemAtIndex(index as isize);
                self._delegate.ivars().items.borrow_mut().remove(strip);
            }
            return;
        }
        if existing.is_none() {
            toolbar.insertItemWithItemIdentifier_atIndex(
                &NSString::from_str(strip),
                toolbar.items().len().saturating_sub(1) as isize,
            );
        }
        let Some(tb_item) = toolbar
            .items()
            .iter()
            .find(|i| i.itemIdentifier().to_string() == strip)
        else {
            return;
        };
        let Some(stack) = tb_item.view().and_then(|v| v.downcast::<NSStackView>().ok()) else {
            return;
        };
        for view in stack.arrangedSubviews().to_vec() {
            stack.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        let target = &self._target;
        let t = &self.tokens;

        for mount in mounts.iter().filter(|m| m.mode == UiMountMode::Prepend) {
            let v = build_native_component_view(mtm, target, t, &self.control_styles, &mount.component);
            stack.addArrangedSubview(&v);
        }

        if has_replace {
            for mount in mounts.iter().filter(|m| m.mode == UiMountMode::Replace) {
                let v = build_native_component_view(
                    mtm,
                    target,
                    t,
                    &self.control_styles,
                    &mount.component,
                );
                stack.addArrangedSubview(&v);
            }
        } else {
            let ext_resolved = self.control_styles.resolve(t, "button", "toolbar", "toolbar.ext");
            let ext_flat = ext_resolved.wants_flat_native_replacement() || self.toolbar_wants_glass_hidden();
            tb_item.setBordered(false);
            let lit = |entry: &ExtensionToolbarItem| {
                entry.active
                    || entry
                        .state_key
                        .as_deref()
                        .and_then(|k| k.strip_prefix("panels."))
                        .is_some_and(|panel| self.open_panels.contains(panel))
            };
            let mut index = 0;
            while index < items.len() {
                let entry = items[index];
                // A cluster: this item and the ones after it in its group.
                if let Some(group) = entry.group.as_deref().filter(|g| !g.is_empty()) {
                    let members: Vec<&ExtensionToolbarItem> = items[index..]
                        .iter()
                        .take_while(|e| e.group.as_deref() == Some(group))
                        .copied()
                        .collect();
                    index += members.len();
                    // As the Tools group: Powermove's capsule segmented control,
                    // even segments, the glyphs at their size.
                    let control = crate::native_control::SegmentedControl::new(
                        mtm,
                        NSControlSize::Regular,
                        members.len(),
                    );
                    // Toggles that follow a pane (`stateKey`) keep their lit
                    // segments; plain actions spring back.
                    let toggles = members.iter().any(|m| m.state_key.is_some());
                    control.setTrackingMode(if toggles {
                        NSSegmentSwitchTracking::SelectAny
                    } else {
                        NSSegmentSwitchTracking::Momentary
                    });
                    for (i, member) in members.iter().enumerate() {
                        let i = i as isize;
                        if let Some(icon) = &member.icon
                            && let Some(img) = extension_toolbar_image(icon, &member.tooltip, t)
                        {
                            control.setImage_forSegment(Some(&img), i);
                            control.setImageScaling_forSegment(NSImageScaling::ScaleNone, i);
                        }
                        if member.label.is_empty() {
                            control.setWidth_forSegment(TOOL_SEGMENT, i);
                        } else {
                            control.setLabel_forSegment(&NSString::from_str(&member.label), i);
                        }
                        control.setToolTip_forSegment(Some(&NSString::from_str(&member.tooltip)), i);
                        control.setEnabled_forSegment(!member.disabled, i);
                        control.setSelected_forSegment(lit(member), i);
                    }
                    let bits = members
                        .iter()
                        .take(62)
                        .enumerate()
                        .fold(0isize, |b, (i, m)| if lit(m) { b | 1 << i } else { b });
                    control.setTag(bits);
                    let ids: Vec<&str> = members.iter().map(|m| m.command.as_str()).collect();
                    control.setIdentifier(Some(&NSString::from_str(
                        &ids.join(&GROUP_SEPARATOR.to_string()),
                    )));
                    unsafe {
                        control.setTarget(Some(target));
                        control.setAction(Some(sel!(extGroupAct:)));
                    }
                    control.sizeToFit();
                    // A flat bar draws the cluster in its own flat style, at
                    // its buttons' height, so it sits level with them.
                    if ext_flat {
                        let seg = self.control_styles.resolve(t, "segmented", "toolbar", "toolbar.ext");
                        control.set_flat_style(Some((&seg, t)));
                        let height = f64::from(seg.height.unwrap_or(t.metrics.control)).round().max(26.);
                        control.setTranslatesAutoresizingMaskIntoConstraints(false);
                        control.heightAnchor().constraintEqualToConstant(height).setActive(true);
                        stack.addArrangedSubview(&control);
                        continue;
                    }
                    // One glass capsule behind the cluster, as the toolbar's
                    // own groups have (macOS 26 and later; earlier, the
                    // control's own bezel).
                    let size = control.fittingSize();
                    // A flat bar (its own glass hidden) takes the control bare.
                    if !self.toolbar_wants_glass_hidden()
                        && objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some()
                    {
                        let glass = NSGlassEffectView::initWithFrame(
                            NSGlassEffectView::alloc(mtm),
                            NSRect::new(NSPoint::ZERO, size),
                        );
                        glass.setCornerRadius(size.height / 2.);
                        // Kept when a flat toolbar hides its own glass: this
                        // capsule is the group's, holding its control.
                        glass.setIdentifier(Some(objc2_foundation::ns_string!("pm.toolbar.group")));
                        control.setFrame(NSRect::new(NSPoint::ZERO, size));
                        glass.setContentView(Some(&control));
                        glass.setTranslatesAutoresizingMaskIntoConstraints(false);
                        glass.widthAnchor().constraintEqualToConstant(size.width).setActive(true);
                        glass.heightAnchor().constraintEqualToConstant(size.height).setActive(true);
                        stack.addArrangedSubview(&glass);
                    } else {
                        stack.addArrangedSubview(&control);
                    }
                    continue;
                }
                index += 1;
                let title = match &entry.badge {
                    Some(badge) if !badge.is_empty() => format!("{} ({badge})", entry.label),
                    _ => entry.label.clone(),
                };
                if ext_flat {
                    let btn = PMFlatToolbarButton::new(mtm, t, &ext_resolved);
                    btn.setTitle(&NSString::from_str(&title));
                    if let Some(icon) = &entry.icon
                        && let Some(img) = extension_toolbar_image(icon, &entry.label, t)
                    {
                        btn.setImage(Some(&img));
                        btn.setImagePosition(if entry.label.is_empty() {
                            NSCellImagePosition::ImageOnly
                        } else {
                            NSCellImagePosition::ImageLeading
                        });
                    } else if !title.is_empty() {
                        btn.setImagePosition(NSCellImagePosition::NoImage);
                    }
                    btn.setIdentifier(Some(&NSString::from_str(&entry.command)));
                    unsafe {
                        btn.setTarget(Some(target));
                        btn.setAction(Some(sel!(extToolbarAct:)));
                    }
                    btn.setToolTip(Some(&NSString::from_str(&entry.tooltip)));
                    btn.setAccessibilityLabel(Some(&NSString::from_str(if entry.label.is_empty() {
                        &entry.tooltip
                    } else {
                        &entry.label
                    })));
                    if lit(entry) || entry.variant == "accent" {
                        btn.set_is_accent(true);
                    }
                    // A shown pane's toggle reads as on, whatever fill the
                    // theme gives the bar's buttons.
                    if lit(entry) {
                        btn.set_selected(true);
                    }
                    btn.set_externally_disabled(entry.disabled);
                    if !entry.menu.is_empty() {
                        let menu = NSMenu::new(mtm);
                        menu.setAutoenablesItems(false);
                        for item in &entry.menu {
                            menu.addItem(&build_extension_menu_item(
                                mtm,
                                target,
                                item,
                                sel!(extToolbarMenuAct:),
                                false,
                            ));
                        }
                        btn.set_click_menu(Some(&menu), false);
                    }
                    btn.update_metrics();
                    btn.paint_layer();
                    stack.addArrangedSubview(&btn);
                    continue;
                }
                let btn = if let Some(icon) = &entry.icon
                    && let Some(img) = extension_toolbar_image(icon, &entry.label, t)
                {
                    let b = unsafe {
                        NSButton::buttonWithTitle_image_target_action(
                            &NSString::from_str(&title),
                            &img,
                            Some(target),
                            Some(sel!(extToolbarAct:)),
                            mtm,
                        )
                    };
                    if entry.label.is_empty() {
                        b.setImagePosition(NSCellImagePosition::ImageOnly);
                    } else {
                        b.setImagePosition(NSCellImagePosition::ImageLeading);
                    }
                    b
                } else {
                    unsafe {
                        NSButton::buttonWithTitle_target_action(
                            &NSString::from_str(&title),
                            Some(target),
                            Some(sel!(extToolbarAct:)),
                            mtm,
                        )
                    }
                };
                btn.setBezelStyle(NSBezelStyle::Toolbar);
                btn.setControlSize(NSControlSize::Regular);
                btn.setIdentifier(Some(&NSString::from_str(&entry.command)));
                btn.setToolTip(Some(&NSString::from_str(&entry.tooltip)));
                if lit(entry) || entry.variant == "accent" {
                    btn.setContentTintColor(Some(&native_color(t.colors.accent)));
                } else if entry.variant == "subtle" {
                    btn.setBordered(false);
                }
                btn.setEnabled(!entry.disabled);
                if !entry.menu.is_empty() {
                    let menu = NSMenu::new(mtm);
                    menu.setAutoenablesItems(false);
                    for item in &entry.menu {
                        menu.addItem(&build_extension_menu_item(
                            mtm,
                            target,
                            item,
                            sel!(extToolbarMenuAct:),
                            false,
                        ));
                    }
                    unsafe {
                        btn.setMenu(Some(&menu));
                    }
                }
                btn.sizeToFit();
                stack.addArrangedSubview(&btn);
            }
        }

        for mount in mounts.iter().filter(|m| m.mode == UiMountMode::Append) {
            let v = build_native_component_view(mtm, target, t, &self.control_styles, &mount.component);
            stack.addArrangedSubview(&v);
        }
        stack.setNeedsLayout(true);
    }

    pub fn set_extension_toolbar_mods(&mut self, mods: &[ExtensionToolbarMod]) {
        self.ext_toolbar_mods = mods.to_vec();
        self.sync_toolbar_mods();
    }

    fn sync_toolbar_mods(&self) {
        let mut combined = Vec::new();
        if let Some(items) = self._target.ivars().toolbar_declaration.borrow().as_ref() {
            combined.extend(items.iter().filter(|item| !toolbar_source::custom(item)).filter_map(|item| {
                let target = toolbar_source::native_id(item);
                if matches!(target, SPACE | FLEXIBLE | "settings") { return None; }
                let patch = ExtensionToolbarMod {
                    target: target.into(),
                    label: toolbar_source::text(item, "label").map(str::to_owned),
                    icon: toolbar_source::text(item, "icon").map(str::to_owned),
                    tooltip: toolbar_source::text(item, "tooltip").map(str::to_owned),
                    ..Default::default()
                };
                (patch.label.is_some() || patch.icon.is_some() || patch.tooltip.is_some()).then_some(patch)
            }));
        }
        if !self.hide_extension_items {
            combined.extend(self.ext_toolbar_mods.iter().filter(|ext_mod| {
                !self.control_toolbar_mods.iter().any(|c| c.target == ext_mod.target)
            }).cloned());
        }
        combined.extend(self.control_toolbar_mods.iter().cloned());
        let base = self.declared_toolbar_order();
        *self._delegate.ivars().mods.borrow_mut() = toolbar_mods_for(&combined, &base);
        let segments = tool_segments(&self._delegate.ivars().mods.borrow());
        self.set_tool_segments(&segments);
        for item in self._toolbar.items().to_vec() {
            self.apply_toolbar_appearance(&item);
        }
        // Panels is out of the bar while hidden: only this brings it back.
        self.sync_panel_library();
        self.order_extension_toolbar();
        // An extension's Tools strip changes width: the title follows it.
        self.sync_tabs();
    }

    /// Applies a [`crate::control_plane::ToolbarOverride`] to the native AppKit
    /// toolbar: order, hidden items (protecting `"settings"`), centered items,
    /// window toolbar style, display mode, visibility, tool segments, and
    /// custom items / spacers while preserving extension-contributed items.
    /// The UI re-ink's fade for the native toolbar's item views (GPU dot
    /// filters cannot picture AppKit views, so they fade with the wave).
    pub fn set_toolbar_ink(&self, alpha: f64) {
        for item in self._toolbar.items().to_vec() {
            if let Some(view) = unsafe { item.view() } {
                view.setAlphaValue(alpha);
            }
        }
    }

    pub fn apply_toolbar_override(
        &mut self,
        override_: &crate::control_plane::ToolbarOverride,
    ) {
        self.hide_extension_items = override_.hide_extension_items.unwrap_or(false);
        self.control_toolbar_hidden = override_.hidden.clone();
        self.control_toolbar_order = override_.order.clone();
        let mut mods: Vec<ExtensionToolbarMod> = override_
            .hidden
            .iter()
            .filter(|id| !id.eq_ignore_ascii_case("settings"))
            .map(|id| ExtensionToolbarMod {
                target: id.clone(),
                hidden: Some(true),
                ..Default::default()
            })
            .collect();
        for (target, patch) in &override_.item_overrides {
            if target.eq_ignore_ascii_case("settings") {
                continue;
            }
            if let Some(existing) = mods.iter_mut().find(|m| m.target == *target) {
                if patch.label.is_some() {
                    existing.label = patch.label.clone();
                }
                if patch.icon.is_some() {
                    existing.icon = patch.icon.clone();
                }
                if patch.tooltip.is_some() {
                    existing.tooltip = patch.tooltip.clone();
                }
                if patch.badge.is_some() {
                    existing.badge = patch.badge.clone();
                }
                if patch.hidden.is_some() {
                    existing.hidden = patch.hidden;
                }
            } else {
                mods.push(ExtensionToolbarMod {
                    target: target.clone(),
                    label: patch.label.clone(),
                    icon: patch.icon.clone(),
                    tooltip: patch.tooltip.clone(),
                    badge: patch.badge.clone(),
                    hidden: patch.hidden,
                    ..Default::default()
                });
            }
        }
        // Keep an explicit script tool subset when a source fork republishes
        // its declaration or another extension refreshes the toolbar.
        if let Some(segments) = &override_.tool_segments {
            let segments = segments.iter().filter_map(|name| tool_index_from_name(name))
                .map(|i| TOOLS[i].0.to_owned()).collect::<Vec<_>>();
            if let Some(entry) = mods.iter_mut().find(|m| m.target == "tools") {
                entry.segments = Some(segments);
            } else {
                mods.push(ExtensionToolbarMod { target: "tools".into(), segments: Some(segments), ..Default::default() });
            }
        }
        self.control_toolbar_mods = mods;

        let (custom_items, custom_spacers) = parse_control_custom_items(&override_.custom_items);
        self.control_toolbar_items = custom_items;
        self.control_toolbar_spacers = custom_spacers;

        self.sync_toolbar_mods();
        self.sync_toolbar_items();

        self.control_toolbar_centered = override_.centered.clone();
        self.sync_toolbar_centering();

        // Window toolbar style.
        let toolbar_style = match override_.style.as_deref() {
            Some("unifiedCompact") => NSWindowToolbarStyle::UnifiedCompact,
            Some("expanded") => NSWindowToolbarStyle::Expanded,
            Some("preference") => NSWindowToolbarStyle::Preference,
            Some("automatic") => NSWindowToolbarStyle::Automatic,
            Some("unified") | None => NSWindowToolbarStyle::Unified,
            _ => NSWindowToolbarStyle::Unified,
        };
        self.window.setToolbarStyle(toolbar_style);

        // Toolbar display mode.
        let display_mode = match override_.display_mode.as_deref() {
            Some("iconAndLabel") => NSToolbarDisplayMode::IconAndLabel,
            Some("labelOnly") => NSToolbarDisplayMode::LabelOnly,
            Some("default") => NSToolbarDisplayMode::Default,
            Some("iconOnly") | None => NSToolbarDisplayMode::IconOnly,
            _ => NSToolbarDisplayMode::IconOnly,
        };
        self._toolbar.setDisplayMode(display_mode);

        // Toolbar visibility. Settings stays reachable: with the toolbar
        // hidden, its gear moves into the title bar's top-right corner.
        let toolbar_visible = override_.visible.unwrap_or(true);
        self._toolbar.setVisible(toolbar_visible);
        self.sync_settings_accessory(!toolbar_visible);
        // The gear itself is never hidden; only its glass can go.
        let glass = override_.settings.as_ref().and_then(|s| s.glass) != Some(false);
        if let Some(item) = self._delegate.make_cached(objc2_foundation::ns_string!("settings")) {
            if glass && item.view().is_some() {
                // Back to a fresh stock gear: an item that hosted a view
                // doesn't draw exactly as before once the view is removed.
                let at = self
                    ._toolbar
                    .items()
                    .iter()
                    .position(|i| i.itemIdentifier().to_string() == "settings");
                self._delegate.ivars().items.borrow_mut().remove("settings");
                self._delegate.ivars().baselines.borrow_mut().remove("settings");
                if let Some(at) = at {
                    self._toolbar.removeItemAtIndex(at as isize);
                    self._toolbar.insertItemWithItemIdentifier_atIndex(
                        objc2_foundation::ns_string!("settings"),
                        at as isize,
                    );
                }
            } else if !glass && item.view().is_none() {
                // Without its capsule AppKit draws an item's image larger
                // than the bar's other icons; a plain button draws the gear
                // at the size it has in glass (as the title-bar gear does).
                item.setView(Some(&self.plain_settings_button()));
                item.setBordered(false);
            }
            if item.isHidden() {
                item.setHidden(false);
            }
        }
        // Home, the project name and its menu (drawn by the tab strip).
        let title_changed = {
            let old = self.title_override.borrow();
            old.home != override_.home
                || old.project_title != override_.project_title
                || old.project_menu != override_.project_menu
        };
        if title_changed {
            *self.title_override.borrow_mut() = override_.clone();
            if let Some(item) = self._delegate.make_cached(objc2_foundation::ns_string!("title")) {
                self.apply_toolbar_appearance(&item);
            }
            *self.tabs_shown.borrow_mut() = Default::default();
            self.sync_tabs();
        }

        // Apply tool segment subset when overridden (keeping tags & flat tools in sync).
        if let Some(wanted) = &override_.effective_tool_segments()
            && let Some((control, _)) = self.tool_groups()
        {
            let mapped: Vec<usize> = wanted
                .iter()
                .filter_map(|name| tool_index_from_name(name))
                .collect();
            let mapped = if mapped.is_empty() {
                DEFAULT_TOOL_SEGMENTS.to_vec()
            } else {
                mapped
            };
            *self._target.ivars().tool_segments.borrow_mut() = mapped.clone();
            let select_menu = self._delegate.ivars().select_menu.borrow().clone();
            let shape_menu = self._delegate.ivars().shape_menu.borrow().clone();
            control.setSegmentCount(mapped.len() as isize);
            for (seg_idx, &tool_idx) in mapped.iter().enumerate() {
                let seg = seg_idx as isize;
                show_tool_segment(&control, seg, tool_idx as isize, &self.tokens);
                let menu = if tool_idx == SELECT_SEGMENT as usize {
                    select_menu.as_deref()
                } else if tool_idx == SHAPE_SEGMENT as usize {
                    shape_menu.as_deref()
                } else {
                    None
                };
                control.setMenu_forSegment(menu, seg);
                control.setShowsMenuIndicator_forSegment(menu.is_some(), seg);
            }
            if let Some(select_seg) = mapped.iter().position(|&m| m == SELECT_SEGMENT as usize) {
                let (glyph, name) = self.timeline_tool.borrow().clone();
                let image = toolbar_symbol(glyph, &name, &self.tokens);
                control.set_segment_image(select_seg as isize, &image, &name);
                control.setToolTip_forSegment(
                    Some(&NSString::from_str(&name)),
                    select_seg as isize,
                );
            }
            if let Some(shape_seg) = mapped.iter().position(|&m| m == SHAPE_SEGMENT as usize) {
                let variant = self.shape_variant.borrow().clone();
                show_shape_at(&control, shape_seg as isize, &variant);
            }
            if let Some(tools_item) = self
                ._toolbar
                .items()
                .to_vec()
                .into_iter()
                .find(|i| i.itemIdentifier().to_string() == "tools")
            {
                self.apply_toolbar_appearance(&tools_item);
            }
            control.sizeToFit();
            let disabled = self.disabled_tools.borrow().clone();
            self.enable_tools(&disabled);
            let selected = self.selected_tool.borrow().clone();
            self.select_tool(&selected);
        }
        if !self.control_styles.is_empty() {
            let registry = self.control_styles.clone();
            self.apply_control_styles_inner(&registry, true);
        }
        self.sync_toolbar_glass_visibility();
        self.tabs_shown.borrow_mut().1 = -1.0;
        self.sync_tabs();
    }

    fn sync_toolbar_centering(&self) {
        // Centered item identifiers (`Some(vec![])` uncenters all; `None` restores `["tools"]`
        // when `tools` is visible). Never center hidden items or leave `title` stranded in the
        // middle with a dead gap on the left when nothing visible precedes it.
        let hidden_set: std::collections::HashSet<String> = self.control_toolbar_hidden
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        let centered_ids: Vec<Retained<NSString>> = match &self.control_toolbar_centered {
            Some(ids) => ids
                .iter()
                .filter(|id| {
                    let lower = id.to_ascii_lowercase();
                    if lower == "settings" || lower == "toolbar.settings" || hidden_set.contains(&lower) {
                        return false;
                    }
                    // A centred title is asked for by name (Resolve and Final Cut
                    // centre the project's name in an otherwise quiet bar), so it
                    // centres whatever else is shown.
                    true
                })
                .map(|id| NSString::from_str(id))
                .collect(),
            None => toolbar_source::centered(
                self._target.ivars().toolbar_declaration.borrow().as_deref(),
                &hidden_set,
            )
            .iter()
            .map(|id| NSString::from_str(id))
            .collect(),
        };
        // A storyboard's tabs float in the bar's middle.
        let centered_ids = if self.tabs_float.get() {
            vec![NSString::from_str("title")]
        } else {
            centered_ids
        };
        self._toolbar
            .setCenteredItemIdentifiers(&objc2_foundation::NSSet::from_retained_slice(
                &centered_ids,
            ));

    }

    /// The gear as a plain (glassless) button that opens Settings.
    fn plain_settings_button(&self) -> Retained<NSButton> {
        let mtm = self.window.mtm();
        let button = unsafe {
            NSButton::buttonWithImage_target_action(
                &toolbar_symbol("gearshape", "Settings", &self.tokens),
                Some(&self._target),
                Some(sel!(act:)),
                mtm,
            )
        };
        button.setBordered(false);
        button.setTag(TOOLBAR.iter().position(|n| *n == "settings").unwrap() as isize);
        button.setToolTip(Some(&NSString::from_str("Settings")));
        button.setAccessibilityLabel(Some(&NSString::from_str("Settings")));
        button
    }

    /// The Settings gear in the title bar's trailing corner while the
    /// toolbar is hidden (`show`), removed when the toolbar returns.
    fn sync_settings_accessory(&self, show: bool) {
        let mut slot = self.settings_accessory.borrow_mut();
        match (show, slot.as_ref()) {
            (true, None) => {
                let mtm = self.window.mtm();
                let height = f64::from(self.tokens.metrics.control);
                let button = self.plain_settings_button();
                button.setAccessibilityIdentifier(Some(&NSString::from_str("shell.titlebar.settings")));
                let container = NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(NSPoint::ZERO, NSSize::new(height + 12., height)),
                );
                button.setFrame(NSRect::new(NSPoint::new(4., 0.), NSSize::new(height, height)));
                container.addSubview(&button);
                let controller = NSTitlebarAccessoryViewController::new(mtm);
                controller.setView(&container);
                controller.setLayoutAttribute(NSLayoutAttribute::Right);
                self.window.addTitlebarAccessoryViewController(&controller);
                *slot = Some(controller);
            }
            (false, Some(controller)) => {
                controller.removeFromParentViewController();
                *slot = None;
            }
            _ => {}
        }
    }

    fn apply_toolbar_appearance(&self, item: &NSToolbarItem) {
        let target = item.itemIdentifier().to_string();
        if target.eq_ignore_ascii_case("settings") {
            return;
        }
        let state = self._delegate.ivars();
        let baselines = state.baselines.borrow();
        let Some(base) = baselines.get(&target) else {
            return;
        };
        let mods = state.mods.borrow();
        let patch = mods.iter().find(|patch| patch.target == target);
        if target == "export" && self.export_activity.is_some() && !self.storyboard_shown() {
            item.setHidden(self.aside() || toolbar_hidden(&mods, &target));
            return;
        }
        let task = (target == "tasks")
            .then_some(self.shown_task_status.as_ref())
            .flatten();
        let task_title = task.map(|task| NSString::from_str(&task.pill()));
        let task_tip = task.map(|task| NSString::from_str(&task.spoken()));
        let title = toolbar_caption(patch, || {
            task_title.as_deref().unwrap_or(&base.label).to_string()
        })
        .map(|caption| NSString::from_str(&caption));
        item.setLabel(title.as_deref().unwrap_or(&base.label));
        item.setTitle(
            title.as_deref().or(task_title.as_deref()).unwrap_or(&base.title)
        );
        let tip = patch
            .and_then(|p| p.tooltip.as_deref())
            .map(NSString::from_str);
        item.setToolTip(
            tip.as_deref()
                .or(task_tip.as_deref())
                .or(base.tooltip.as_deref()),
        );
        let icon = patch.and_then(|p| p.icon.as_deref()).and_then(|icon| {
            extension_toolbar_image(icon, &item.label().to_string(), &self.tokens)
        });
        let task_image = task.map(|task| task_toolbar_image(task, 0., &self.tokens));
        item.setImage(
            icon.as_deref()
                .or(task_image.as_deref())
                .or(base.image.as_deref()),
        );
        if target == "tools"
            && let Some((control, _)) = self.tool_groups()
            && let Some(select) = tool_segment(&control, SELECT_SEGMENT)
        {
            let (glyph, name) = self.timeline_tool.borrow().clone();
            let fallback = toolbar_symbol(glyph, &name, &self.tokens);
            control.set_segment_image(select, icon.as_deref().unwrap_or(&fallback), &name);
            control.setAccessibilityLabel(Some(&item.label()));
            control.setToolTip(tip.as_deref());
            control.setLabel_forSegment(
                title.as_deref().unwrap_or(objc2_foundation::ns_string!("")),
                select,
            );
            // Select keeps the room its chevron needs, as Shape does.
            control.setWidth_forSegment(
                if title.is_some() {
                    0.
                } else {
                    TOOL_SEGMENT + SEGMENT_MENU_INDICATOR
                },
                select,
            );
            control.sizeToFit();
        }
        if target == "export" && self.storyboard_shown() {
            create_project_look(item, &self.tokens);
        }
        if let Some(flat_btn) = state.flat_items.borrow().get(&target).cloned()
            && item
                .view()
                .is_some_and(|v| std::ptr::eq(&*v, &**flat_btn as &NSView))
        {
            let canonical_menu = match target.as_str() {
                "add" => state.add_menu.borrow().clone(),
                "tasks" => state.tasks_menu.borrow().clone(),
                _ => None,
            };
            sync_flat_button_from_toolbar_item(
                &flat_btn,
                &target,
                item,
                Some(base),
                &self.tokens,
                &self._target,
                self.export_activity,
                task,
                canonical_menu.as_deref(),
            );
            flat_btn.update_metrics();
            flat_btn.paint_layer();
        }
        if target == "title"
            && let Ok(button) = state.home.ivars().label.clone().downcast::<NSButton>()
        {
            // chrome.toolbar.home: the agent's icon, tooltip and command
            // (an extension mod's icon/tooltip still wins over them).
            let home_cfg = self.title_override.borrow().home.clone().unwrap_or_default();
            let fallback = toolbar_symbol(
                home_cfg.icon.as_deref().unwrap_or("house"),
                home_cfg.tooltip.as_deref().unwrap_or("Projects"),
                &self.tokens,
            );
            button.setImage(Some(icon.as_deref().unwrap_or(&fallback)));
            let home_tip = home_cfg.tooltip.as_deref().map(NSString::from_str);
            button.setToolTip(Some(
                tip.as_deref().or(home_tip.as_deref()).unwrap_or(&base.label),
            ));
            match home_cfg.command.as_deref() {
                Some(command) => {
                    // extToolbarAct: runs the command named by the identifier.
                    unsafe { button.setAction(Some(sel!(extToolbarAct:))) };
                    button.setIdentifier(Some(&NSString::from_str(command)));
                }
                None => {
                    unsafe { button.setAction(Some(sel!(act:))) };
                    button.setIdentifier(None);
                }
            }
            state.home.setHidden(home_cfg.visible == Some(false));
            button.setAccessibilityLabel(Some(&item.label()));
            button.setTitle(title.as_deref().unwrap_or(objc2_foundation::ns_string!("")));
            button.setImagePosition(if title.is_some_and(|title| !title.is_empty()) {
                NSCellImagePosition::ImageLeading
            } else {
                NSCellImagePosition::ImageOnly
            });
            let height = f64::from(self.tokens.metrics.control);
            let width = if button.title().is_empty() {
                height
            } else {
                button.sizeToFit();
                button.frame().size.width.clamp(height, height.max(164.))
            };
            let size = NSSize::new(width, height);
            button.setFrameSize(size);
            state.home.setFrameSize(size);
            // The strip is laid out by hand, so a new Home width needs a rebuild.
            if let Some(holder) = unsafe { state.home.superview() }
                && holder.frame().size.width != width
            {
                self.tabs_shown.borrow_mut().1 = -1.;
                self.sync_tabs();
            }
        }
        let hidden = match target.as_str() {
            "tools" | "add" => self.aside(),
            "export" => self.aside() && !self.storyboard_shown(),
            "panelLibrary" => {
                self.sync_panel_library();
                return;
            }
            "tasks" => task.is_none(),
            "agent" => {
                if let Some(button) = agent_launcher_button(&self._toolbar) {
                    button.set_toolbar_mod(patch.cloned());
                }
                self.sync_agent_button();
                return;
            }
            _ => base.hidden,
        };
        let style_hidden = {
            let class = match target.as_str() {
                "tools" => "segmented",
                "add" => "menuButton",
                "title" => "label",
                _ => "button",
            };
            self.control_styles
                .resolve(&self.tokens, class, "toolbar", &format!("toolbar.{target}"))
                .hidden
        };
        item.setHidden(hidden || style_hidden || toolbar_hidden(&mods, &target));
    }

    fn order_extension_toolbar(&self) {
        let toolbar = &self._toolbar;
        let items = toolbar.items();
        let base = self.declared_toolbar_order();
        let mut present_items: Vec<String> = base.iter()
            .filter(|id| !matches!(id.as_str(), SPACE | FLEXIBLE))
            .filter(|id| id.as_str() != "panelLibrary" || (!self.aside()
                && !toolbar_hidden(&self._delegate.ivars().mods.borrow(), "panelLibrary")
                && !self.control_styles.resolve(&self.tokens, "button", "toolbar", "toolbar.panelLibrary").hidden))
            .cloned().collect();
        present_items.extend(items.iter().map(|item| item.itemIdentifier().to_string())
            .filter(|id| EXT_TOOLBAR_ZONES.iter().any(|(strip, _)| *strip == id)));
        let order = resolve_toolbar_order_from_base(
            &base,
            self.control_toolbar_order.as_deref(),
            &self._delegate.ivars().mods.borrow(),
            &self.control_toolbar_spacers,
            &present_items,
        );
        reconcile_toolbar_order(toolbar, order);
    }

    pub fn set_extension_add_items(&mut self, entries: &[ExtensionAddMenuItem]) {
        let Some(menu) = toolbar_menu_for(&self._delegate, &self._toolbar, "add") else {
            return;
        };
        let mtm = self._target.mtm();
        for item in menu
            .itemArray()
            .iter()
            .filter(|item| item.tag() == EXT_MENU_TAG)
        {
            menu.removeItem(&item);
        }
        let mut section = None;
        for (index, entry) in entries.iter().enumerate() {
            if index == 0 || entry.section.as_deref() != section {
                let separator = NSMenuItem::separatorItem(mtm);
                separator.setTag(EXT_MENU_TAG);
                menu.addItem(&separator);
                section = entry.section.as_deref();
                if let Some(title) = section.filter(|title| !title.is_empty()) {
                    let heading = named_item(mtm, title, "");
                    heading.setEnabled(false);
                    heading.setTag(EXT_MENU_TAG);
                    unsafe { heading.setRepresentedObject(None) };
                    menu.addItem(&heading);
                }
            }
            let item = named_item(mtm, &entry.label, &entry.command);
            unsafe {
                item.setTarget(Some(&self._target));
            }
            item.setTag(EXT_MENU_TAG);
            item.setToolTip(entry.tooltip.as_deref().map(NSString::from_str).as_deref());
            if let Some(icon) = &entry.icon {
                item.setImage(extension_toolbar_image(icon, &entry.label, &self.tokens).as_deref());
            }
            menu.addItem(&item);
        }
    }
}

fn reconcile_toolbar_order(toolbar: &NSToolbar, order: Vec<String>) {
    let flex = unsafe { NSToolbarFlexibleSpaceItemIdentifier }.to_string();
    let space = unsafe { NSToolbarSpaceItemIdentifier }.to_string();
    let target_ids: Vec<String> = order
        .into_iter()
        .map(|name| match name.as_str() {
            FLEXIBLE => flex.clone(),
            SPACE => space.clone(),
            _ => name,
        })
        .collect();
    for (index, name) in target_ids.iter().enumerate() {
        let current = toolbar.items();
        if current
            .iter()
            .nth(index)
            .is_some_and(|item| item.itemIdentifier().to_string() == *name)
        {
            continue;
        }
        if let Some(from) = current
            .iter()
            .enumerate()
            .skip(index + 1)
            .find_map(|(i, item)| (item.itemIdentifier().to_string() == *name).then_some(i))
        {
            toolbar.removeItemAtIndex(from as isize);
            toolbar.insertItemWithItemIdentifier_atIndex(
                &NSString::from_str(name),
                index as isize,
            );
        } else {
            toolbar.insertItemWithItemIdentifier_atIndex(
                &NSString::from_str(name),
                index as isize,
            );
        }
    }
    while toolbar.items().len() > target_ids.len() {
        let last = toolbar.items().len() - 1;
        toolbar.removeItemAtIndex(last as isize);
    }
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

#[derive(Clone)]
struct ToolbarAppearance {
    label: Retained<NSString>,
    title: Retained<NSString>,
    tooltip: Option<Retained<NSString>>,
    image: Option<Retained<NSImage>>,
    hidden: bool,
    view: Option<Retained<NSView>>,
    bordered: bool,
    style: NSToolbarItemStyle,
    background_tint_color: Option<Retained<NSColor>>,
}

impl ToolbarAppearance {
    fn read(item: &NSToolbarItem) -> Self {
        Self {
            label: item.label(),
            title: item.title(),
            tooltip: item.toolTip(),
            image: item.image(),
            hidden: item.isHidden(),
            view: item.view(),
            bordered: item.isBordered(),
            style: item.style(),
            background_tint_color: item.backgroundTintColor(),
        }
    }
}

#[cfg(test)]
fn toolbar_mods(mods: &[ExtensionToolbarMod]) -> Vec<ExtensionToolbarMod> {
    toolbar_mods_for(mods, &TOOLBAR_ORDER.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>())
}

fn toolbar_mods_for(mods: &[ExtensionToolbarMod], base: &[String]) -> Vec<ExtensionToolbarMod> {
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

fn toolbar_caption(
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
fn tool_segments(mods: &[ExtensionToolbarMod]) -> Vec<isize> {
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

fn toolbar_hidden(mods: &[ExtensionToolbarMod], target: &str) -> bool {
    mods.iter()
        .any(|patch| patch.target == target && patch.hidden == Some(true))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolbarSpacerKind {
    Space,
    FlexibleSpace,
}

impl ToolbarSpacerKind {
    fn from_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "space" => Some(Self::Space),
            "flexibleSpace" | "flexible" => Some(Self::FlexibleSpace),
            _ => None,
        }
    }

    fn slot_id(self) -> &'static str {
        match self {
            Self::Space => SPACE,
            Self::FlexibleSpace => FLEXIBLE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToolbarSpacer {
    kind: ToolbarSpacerKind,
    zone: String,
    order: i32,
}

fn parse_control_custom_items(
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
fn resolve_toolbar_order(
    custom_order: Option<&[String]>,
    mods: &[ExtensionToolbarMod],
    spacers: &[ToolbarSpacer],
    present_items: &[String],
) -> Vec<String> {
    resolve_toolbar_order_from_base(&TOOLBAR_ORDER.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        custom_order, mods, spacers, present_items)
}

fn resolve_toolbar_order_from_base(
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

fn toolbar_order(mods: &[ExtensionToolbarMod]) -> Vec<&'static str> {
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

fn extension_toolbar_image(icon: &str, label: &str, tokens: &Tokens) -> Option<Retained<NSImage>> {
    crate::icons::glyph(icon)
        .and_then(|glyph| glyph_image(glyph, f64::from(tokens.metrics.symbol_toolbar), label))
        .or_else(|| {
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(icon),
                Some(&NSString::from_str(label)),
            )
        })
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

/// Tag used to identify extension-contributed menu bar items & custom top-level menus.
const EXT_MENU_TAG: isize = 0x504D_4558;

fn settings_accelerator((key, flags): &(String, u64)) -> bool {
    key == "," && *flags == NSEventModifierFlags::Command.0 as u64
}

fn build_extension_menu_item(
    mtm: MainThreadMarker,
    target: &Target,
    spec: &ExtensionMenuItem,
    action: objc2::runtime::Sel,
    shortcuts: bool,
) -> Retained<NSMenuItem> {
    if spec.separator {
        let sep = NSMenuItem::separatorItem(mtm);
        sep.setTag(EXT_MENU_TAG);
        return sep;
    }
    let (key, flags) = spec
        .key
        .as_deref()
        .filter(|_| shortcuts)
        .map(menu::accelerator)
        .filter(|shortcut| !settings_accelerator(shortcut))
        .unwrap_or_default();
    let item_action = spec.command.as_ref().map(|_| action);
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&spec.label),
            item_action,
            &NSString::from_str(&key),
        )
    };
    item.setKeyEquivalentModifierMask(NSEventModifierFlags(flags as _));
    if let Some(icon) = &spec.icon {
        item.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(icon),
                Some(&NSString::from_str(&spec.label)),
            )
            .as_deref(),
        );
    }
    item.setTag(EXT_MENU_TAG);
    item.setState(if spec.checked {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    item.setEnabled(!spec.disabled);
    if let Some(cmd) = &spec.command {
        unsafe {
            item.setRepresentedObject(Some(&NSString::from_str(cmd)));
            item.setTarget(Some(target));
        }
    }
    if !spec.submenu.is_empty() {
        let sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(&spec.label));
        sub.setAutoenablesItems(false);
        for child in &spec.submenu {
            sub.addItem(&build_extension_menu_item(
                mtm, target, child, action, shortcuts,
            ));
        }
        item.setSubmenu(Some(&sub));
        unsafe {
            item.setTarget(Some(&sub));
            item.setAction(Some(sel!(submenuAction:)));
        }
    }
    item
}

/// Layer 1: synchronizes v4 extension menu bar contributions into `NSApplication.mainMenu()`.
/// Cleanly removes previous extension items on every update/unload without disturbing built-in menus.
pub fn set_extension_menus(sections: &[ExtensionMenuSection]) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(root) = app.mainMenu() else {
        return;
    };
    // 1. Remove all previously added extension top-level menus and submenu rows.
    let top_items: Vec<_> = root.itemArray().to_vec();
    for top in top_items {
        if top.tag() == EXT_MENU_TAG {
            root.removeItem(&top);
            continue;
        }
        if let Some(sub) = top.submenu() {
            let children: Vec<_> = sub.itemArray().to_vec();
            for child in children {
                if child.tag() == EXT_MENU_TAG {
                    sub.removeItem(&child);
                }
            }
        }
    }
    if sections.is_empty() {
        return;
    }
    let target = MENU_TARGET.with(|t| t.borrow().clone());
    let Some(target) = target else {
        return;
    };

    for section in sections {
        if section.items.is_empty() {
            continue;
        }
        let existing_sub = root
            .itemArray()
            .iter()
            .find(|top| top.title().to_string().eq_ignore_ascii_case(&section.menu_name))
            .and_then(|top| top.submenu());
        let submenu = if let Some(sub) = existing_sub {
            let sep = NSMenuItem::separatorItem(mtm);
            sep.setTag(EXT_MENU_TAG);
            sub.addItem(&sep);
            sub
        } else {
            let sub = NSMenu::initWithTitle(
                NSMenu::alloc(mtm),
                &NSString::from_str(&section.menu_name),
            );
            sub.setAutoenablesItems(false);
            let top = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&section.menu_name),
                    None,
                    &NSString::from_str(""),
                )
            };
            top.setTag(EXT_MENU_TAG);
            top.setSubmenu(Some(&sub));
            // Insert custom top-level menus right before Window/Help.
            let insert_at = root
                .itemArray()
                .iter()
                .position(|i| matches!(i.title().to_string().as_str(), "Window" | "Help"))
                .unwrap_or(root.numberOfItems() as usize);
            root.insertItem_atIndex(&top, insert_at as isize);
            sub
        };
        for item in &section.items {
            submenu.addItem(&build_extension_menu_item(
                mtm,
                &target,
                item,
                sel!(actNamed:),
                true,
            ));
        }
    }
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
/// The pill's glyph: a track with the share done drawn over it from the
/// top, a quarter arc at `turn` when the share is unknown, or a check.
fn task_toolbar_image(status: &TaskStatus, turn: f64, t: &Tokens) -> Retained<NSImage> {
    let size = t.metrics.symbol_toolbar as f64;
    let (ink, track) = (t.colors.accent, t.colors.separator);
    let (finished, progress) = (status.finished, status.progress);
    let draw = block2::RcBlock::new(move |rect: NSRect| -> objc2::runtime::Bool {
        let centre = NSPoint::new(rect.size.width / 2., rect.size.height / 2.);
        let radius = rect.size.width / 2. - 1.5;
        if finished {
            let path = NSBezierPath::bezierPath();
            let w = rect.size.width;
            path.moveToPoint(NSPoint::new(w * 0.22, w * 0.5));
            path.lineToPoint(NSPoint::new(w * 0.42, w * 0.3));
            path.lineToPoint(NSPoint::new(w * 0.78, w * 0.7));
            path.setLineWidth(1.75);
            path.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
            path.setLineJoinStyle(objc2_app_kit::NSLineJoinStyle::Round);
            native_color(ink).setStroke();
            path.stroke();
            return objc2::runtime::Bool::YES;
        }
        let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(centre.x - radius, centre.y - radius),
            NSSize::new(radius * 2., radius * 2.),
        ));
        ring.setLineWidth(1.75);
        native_color(track).setStroke();
        ring.stroke();
        let (start, sweep) = match progress {
            Some(p) => (90., p.clamp(0., 1.) as f64 * 360.),
            None => (90. - turn * 360., 90.),
        };
        if sweep > 0. {
            let arc = NSBezierPath::bezierPath();
            arc.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
                centre,
                radius,
                start,
                start - sweep,
                true,
            );
            arc.setLineWidth(1.75);
            arc.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
            native_color(ink).setStroke();
            arc.stroke();
        }
        objc2::runtime::Bool::YES
    });
    let image =
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(size, size), false, &draw);
    image.setAccessibilityDescription(Some(&NSString::from_str(&status.spoken())));
    image
}
/// A primary-label sparkle; an accent working ring or a trailing notice dot.
/// AppKit retains ownership of the bezel and inactive-window treatment.
#[cfg(test)]
fn agent_toolbar_image(status: &AgentStatus, turn: f64, t: &Tokens) -> Retained<NSImage> {
    let glyph = symbol("sparkles", "Agent");
    let config =
        objc2_app_kit::NSImageSymbolConfiguration::configurationWithPointSize_weight(15., unsafe {
            objc2_app_kit::NSFontWeightMedium
        });
    let glyph = glyph.imageWithSymbolConfiguration(&config).unwrap_or(glyph);
    let size = 23.;
    let accent = t.colors.accent;
    let secondary = t.colors.secondary;
    let (working, attention) = (status.working, status.attention);
    let (failed, unread) = (status.failed, status.unread);
    let dot = t.metrics.status_dot as f64;
    let draw = block2::RcBlock::new(move |rect: NSRect| -> objc2::runtime::Bool {
        let inner = glyph.size();
        let at = NSRect::new(
            NSPoint::new(
                (rect.size.width - inner.width) / 2.,
                (rect.size.height - inner.height) / 2.,
            ),
            inner,
        );
        glyph.drawInRect(at);
        // Neutral primary ink, including idle; AppKit owns inactive dimming.
        NSColor::labelColor().set();
        NSRectFillUsingOperation(at, NSCompositingOperation::SourceAtop);
        if working && !attention && !failed && !unread {
            let path = NSBezierPath::bezierPath();
            let centre = NSPoint::new(rect.size.width / 2., rect.size.height / 2.);
            let start = 90. - turn * 360.;
            path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
                centre,
                rect.size.width / 2. - 1.,
                start,
                start - 270.,
                true,
            );
            path.setLineWidth(1.5);
            native_color(accent).setStroke();
            path.stroke();
        }
        if attention || failed || unread {
            let r = NSRect::new(
                NSPoint::new(rect.size.width - dot, rect.size.height - dot),
                NSSize::new(dot, dot),
            );
            let ink = if attention {
                native_color(accent)
            } else if failed {
                NSColor::systemRedColor()
            } else {
                native_color(secondary)
            };
            ink.setFill();
            NSBezierPath::bezierPathWithOvalInRect(r).fill();
        }
        objc2::runtime::Bool::YES
    });
    let image =
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(size, size), false, &draw);
    image.setAccessibilityDescription(Some(&NSString::from_str("Agent")));
    image
}
fn agent_window_title(project: &str, running: bool) -> String {
    if running {
        format!("● {project}")
    } else {
        project.to_owned()
    }
}
fn title_agent_dot(t: &Tokens) -> Retained<NSImage> {
    let palette = t.sketch();
    let light = t.scheme == Scheme::Light;
    let draw = block2::RcBlock::new(move |_: NSRect| -> objc2::runtime::Bool {
        let path = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(2., 2.),
            NSSize::new(4., 4.),
        ));
        native_color(palette.core).setFill();
        path.fill();
        if light {
            native_color(palette.ink).setStroke();
            path.setLineWidth(1.);
            path.stroke();
        }
        objc2::runtime::Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(8., 8.), false, &draw)
}
#[cfg(test)]
mod coedit_window_presence_tests {
    use super::agent_window_title;
    #[test]
    fn window_menu_presence_is_static_and_preserves_the_project_name() {
        assert_eq!(agent_window_title("Lettering", true), "● Lettering");
        assert_eq!(agent_window_title("Lettering", false), "Lettering");
    }
}
impl Host {
    pub fn agent_effect_frames(&self) -> u64 {
        self.agent_effect_frames.get()
    }
    fn set_agent_presence(&mut self, _status: &AgentStatus) {
        if let Some(index) = self
            ._toolbar
            .items()
            .iter()
            .position(|i| i.itemIdentifier().to_string() == "agentPresence")
        {
            self._toolbar.removeItemAtIndex(index as isize);
        }
        if let Some(launcher) = agent_launcher_button(&self._toolbar) {
            launcher.set_presence_visible(false);
        }
    }

    /// Updates the co-editing chip, project tab and Agent tooltip.
    pub fn set_agent_status(&mut self, mut status: AgentStatus) {
        if !status.working
            && status.undo_document == self.agent_status.undo_document
            && self.agent_status.undo_feedback.is_some()
        {
            status.undo_feedback = self.agent_status.undo_feedback;
            status.undo_available = self.agent_status.undo_available;
        }
        self.apply_agent_status(status);
    }

    pub fn begin_agent_undo(&mut self, document: Option<u64>) -> Option<u64> {
        if self.agent_status.working || self.agent_status.undo_feedback == Some(AgentStatus::UNDOING) {
            return None;
        }
        let mut status = self.agent_status.clone();
        status.undo_document = document;
        status.undo_feedback = Some(AgentStatus::UNDOING);
        self.apply_agent_status(status);
        Some(self.agent_presence_generation.get())
    }

    pub fn agent_undo_pending(&self, document: Option<u64>, version: u64) -> bool {
        self.agent_presence_generation.get() == version
            && self.agent_status.undo_document == document
            && self.agent_status.undo_feedback == Some(AgentStatus::UNDOING)
    }

    pub fn finish_agent_undo(
        &mut self,
        document: Option<u64>,
        version: u64,
        title: &'static str,
        retry: bool,
    ) -> bool {
        if !self.agent_undo_pending(document, version) {
            return false;
        }
        let mut status = self.agent_status.clone();
        status.undo_feedback = Some(title);
        status.undo_available = retry;
        self.apply_agent_status(status);
        true
    }

    fn apply_agent_status(&mut self, status: AgentStatus) {
        if status == self.agent_status {
            return;
        }
        if status.working != self.agent_status.working {
            let title = self.document.borrow().0.clone();
            self.window
                .setTitle(&NSString::from_str(&agent_window_title(
                    &title,
                    status.working,
                )));
            self.sync_tabs();
        }
        self.set_agent_presence(&status);

        self.paint_agent_status(status, false);
    }
    fn paint_agent_status(&mut self, status: AgentStatus, force: bool) {
        if let Some(item) = self
            ._toolbar
            .items()
            .iter()
            .find(|i| i.itemIdentifier().to_string() == "agent")
        {
            item.setToolTip(Some(&NSString::from_str(&status.tooltip())));
        }
        let tokens = self.tokens.clone();
        let presence = self
            ._toolbar
            .items()
            .iter()
            .find(|i| i.itemIdentifier().to_string() == "agentPresence")
            .and_then(|i| i.view())
            .and_then(|v| v.downcast::<CoeditPresence>().ok());
        if let Some(view) = &presence {
            view.set_status(&status, &tokens, force);
        }
        let visual_changed = force
            || status.failed != self.agent_status.failed
            || status.unread != self.agent_status.unread
            || status.working != self.agent_status.working
            || status.attention != self.agent_status.attention
            || status.paused != self.agent_status.paused
            || status.held != self.agent_status.held
            || status.undo_feedback != self.agent_status.undo_feedback;
        let turning = presence.is_some()
            && status.working
            && !status.attention
            && !status.paused
            && !status.held
            && !status.failed
            && !status.unread
            && !tokens.accessibility.reduce_motion;
        if !turning {
            if let Some(timer) = self.agent_timer.take() {
                timer.invalidate();
            }
            if visual_changed && let Some(view) = &presence {
                view.paint_marker(&status, 0., &tokens);
            }
        } else if self.agent_timer.is_none() && let Some(view) = presence {
            view.paint_marker(&status, 0., &tokens);
            let weak = objc2::rc::Weak::new(&*view);
            let started = std::time::Instant::now();
            let shown = status.clone();
            let frame_count = self.agent_effect_frames.clone();
            let step =
                block2::RcBlock::new(move |timer: std::ptr::NonNull<objc2_foundation::NSTimer>| {
                    let Some(view) = weak.load() else {
                        unsafe { timer.as_ref().invalidate(); }
                        return;
                    };
                    let elapsed = started.elapsed().as_secs_f64();
                    if elapsed >= 12. {
                        view.paint_marker(&shown, 0., &tokens);
                        // Keep the invalidated timer in agent_timer until the
                        // run ends: elapsed text updates must not restart it.
                        unsafe {
                            timer.as_ref().invalidate();
                        }
                    } else if !view.isHiddenOrHasHiddenAncestor() && view.window().is_some() {
                        frame_count.set(frame_count.get() + 1);
                        view.paint_marker(&shown, elapsed, &tokens);
                    }
                });
            let timer = unsafe {
                objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(
                    1. / 20.,
                    true,
                    &step,
                )
            };
            unsafe {
                objc2_foundation::NSRunLoop::mainRunLoop()
                    .addTimer_forMode(&timer, objc2_foundation::NSRunLoopCommonModes);
            }
            self.agent_timer = Some(timer);
        }
        self.agent_status = status;
    }
}
impl Host {
    /// Shows the running task on the toolbar's pill, or hides the pill
    /// (`None`, or an empty title). The arc of an unknown share turns, still
    /// under Reduce Motion.
    pub fn set_task(&mut self, status: Option<TaskStatus>) {
        self.task_status = status.filter(|s| !s.title.is_empty());
        self.update_task_pill();
    }

    /// Use the same task pill for native file transfers while no import is active.
    pub fn set_receiving_drops(&mut self, pending: usize) {
        self.receiving_drops = pending;
        self.update_task_pill();
    }

    fn update_task_pill(&mut self) {
        let status = match (&self.task_status, self.receiving_drops) {
            (Some(task), _) if !task.finished => Some(task.clone()),
            (_, 0) => self.task_status.clone(),
            _ => Some(TaskStatus {
                title: "Receiving dropped media".into(),
                ..Default::default()
            }),
        };
        if status == self.shown_task_status {
            return;
        }
        let Some(item) = self
            ._toolbar
            .items()
            .iter()
            .find(|i| i.itemIdentifier().to_string() == "tasks")
        else {
            return;
        };
        let Some(menu) = toolbar_menu_for(&self._delegate, &self._toolbar, "tasks") else {
            return;
        };
        let tokens = self.tokens.clone();
        let Some(shown) = status.clone() else {
            if let Some(timer) = self.task_timer.take() {
                timer.invalidate();
            }
            item.setHidden(true);
            self.shown_task_status = None;
            return;
        };
        self.shown_task_status = status.clone();
        self.apply_toolbar_appearance(&item);
        // The menu: what runs, the file, then Cancel.
        let mtm = self._target.mtm();
        menu.removeAllItems();
        let line = |text: &str| {
            let row = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(text),
                    None,
                    &NSString::from_str(""),
                )
            };
            row.setEnabled(false);
            row
        };
        menu.addItem(&line(if shown.finished {
            "Done"
        } else {
            shown.title.as_str()
        }));
        if !shown.detail.is_empty() && !shown.finished {
            menu.addItem(&line(&shown.detail));
        }
        if let (Some((label, command)), false) = (&shown.cancel, shown.finished) {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            let row = named_item(mtm, label, command);
            unsafe { row.setTarget(Some(&self._target)) };
            menu.addItem(&row);
        }
        let turning =
            !shown.finished && shown.progress.is_none() && !tokens.accessibility.reduce_motion;
        if !turning {
            if let Some(timer) = self.task_timer.take() {
                timer.invalidate();
            }
        } else if self.task_timer.is_none() {
            let started = std::time::Instant::now();
            let item = item.clone();
            let delegate = self._delegate.clone();
            let step =
                block2::RcBlock::new(move |_: std::ptr::NonNull<objc2_foundation::NSTimer>| {
                    if delegate
                        .ivars()
                        .mods
                        .borrow()
                        .iter()
                        .any(|p| p.target == "tasks" && p.icon.is_some())
                    {
                        return;
                    }
                    let turn = started.elapsed().as_secs_f64() % 1.;
                    let img = task_toolbar_image(&shown, turn, &tokens);
                    if let Some(current) = delegate.ivars().items.borrow().get("tasks").cloned() {
                        current.setImage(Some(&img));
                    } else {
                        item.setImage(Some(&img));
                    }
                    if let Some(btn) = delegate.ivars().flat_items.borrow().get("tasks").cloned() {
                        btn.setImage(Some(&img));
                        btn.paint_layer();
                    }
                });
            let timer = unsafe {
                objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(
                    1. / 30.,
                    true,
                    &step,
                )
            };
            unsafe {
                objc2_foundation::NSRunLoop::mainRunLoop()
                    .addTimer_forMode(&timer, objc2_foundation::NSRunLoopCommonModes);
            }
            self.task_timer = Some(timer);
        }
        self.shown_task_status = status;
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
/// Native viewer slot placement published in one composition frame.
#[derive(Clone, Copy, PartialEq)]
struct SlotGeometry {
    frame: NSRect,
    layer: NSRect,
    scale: f64,
    crop: Option<[u32; 4]>,
    /// The continuous radius of the slot's bottom-left and bottom-right
    /// corners (zero: square), where it meets its panel's rounded corners.
    corners: [f64; 2],
}
/// The viewer layer's frame in a `slot` points wide and high, for a canvas
/// zoomed to `canvas` points, centred on the slot and moved by `pan` (points,
/// y down), plus, when part of the canvas lies outside the slot, the
/// drawable's window onto the whole canvas in device pixels:
/// `[x, y, canvas width, canvas height]`. The engine renders only that
/// window, so zooming in or panning away never renders pixels nobody sees.
pub fn viewer_window(
    slot: [f64; 2],
    canvas: [f64; 2],
    scale: f64,
    pan: [f64; 2],
) -> (NSRect, Option<[u32; 4]>) {
    // Canvas edges in the slot, top-left origin.
    let start = [
        (slot[0] - canvas[0]) / 2. + pan[0],
        (slot[1] - canvas[1]) / 2. + pan[1],
    ];
    // The part of the canvas inside the slot. A canvas panned wholly out keeps
    // a sliver at its nearest edge (the slot clips it) so the window is never empty.
    let span = |axis: usize| {
        let (lo, hi) = (start[axis], start[axis] + canvas[axis]);
        let (mut a, mut b) = (0f64.clamp(lo, hi), slot[axis].clamp(lo, hi));
        let least = canvas[axis].min(1.);
        if b - a < least {
            if a + least <= hi {
                b = a + least;
            } else {
                a = b - least;
            }
        }
        (a, b)
    };
    let ((x0, x1), (y0, y1)) = (span(0), span(1));
    let frame = NSRect::new(
        NSPoint::new(x0, slot[1] - y1),
        NSSize::new(x1 - x0, y1 - y0),
    );
    const FIT_EPSILON: f64 = 1e-6;
    if x0 <= start[0] + FIT_EPSILON
        && y0 <= start[1] + FIT_EPSILON
        && (x1 - x0 - canvas[0]).abs() <= FIT_EPSILON
        && (y1 - y0 - canvas[1]).abs() <= FIT_EPSILON
    {
        return (frame, None);
    }
    // The drawable is `visible × scale` rounded, as the layer sizes it; the
    // window starts on a whole pixel and always lies on its canvas.
    let px = |v: f64| (v * scale).round().max(1.) as u32;
    let (cw, ch) = (px(canvas[0]), px(canvas[1]));
    let (w, h) = (px(x1 - x0).min(cw), px(y1 - y0).min(ch));
    let at = |v: f64, room: u32| ((v * scale + 1e-6).floor().max(0.) as u32).min(room);
    (
        frame,
        Some([at(x0 - start[0], cw - w), at(y0 - start[1], ch - h), cw, ch]),
    )
}
/// Scale a cached (possibly cropped) raster about the same composition point.
/// Layer coordinates are bottom-up; navigation pan is top-down, in points.
fn cached_zoom_frame(
    frame: NSRect,
    slot: [f64; 2],
    ratio: f64,
    old_pan: [f64; 2],
    pan: [f64; 2],
) -> NSRect {
    NSRect::new(
        NSPoint::new(
            slot[0] / 2. + pan[0] + (frame.origin.x - slot[0] / 2. - old_pan[0]) * ratio,
            slot[1] / 2. - pan[1] + (frame.origin.y - slot[1] / 2. + old_pan[1]) * ratio,
        ),
        NSSize::new(frame.size.width * ratio, frame.size.height * ratio),
    )
}
/// Whether scaling/panning `cached` still covers every visible pixel of
/// `target`. An uncropped cached layer holds the whole composition, so scaling
/// or panning it never reveals missing canvas; a cropped layer only holds its
/// clipped slice, so zooming out or panning past its edges would show a
/// cut-off rectangle unless we re-present at the live target geometry.
fn cached_raster_covers(cached: SlotGeometry, cached_frame: NSRect, target: SlotGeometry) -> bool {
    if cached.crop.is_none() {
        return true;
    }
    const EPS: f64 = 0.5;
    let cl = cached_frame.origin.x;
    let cb = cached_frame.origin.y;
    let cr = cl + cached_frame.size.width;
    let ct = cb + cached_frame.size.height;
    let tl = target.layer.origin.x;
    let tb = target.layer.origin.y;
    let tr = tl + target.layer.size.width;
    let tt = tb + target.layer.size.height;
    cl <= tl + EPS && cb <= tb + EPS && cr >= tr - EPS && ct >= tt - EPS
}
#[derive(Clone, Default)]
pub(crate) struct NativePanelGeometry {
    pub bodies: Vec<(String, crate::layout::Rect)>,
    pub clips: Vec<(String, crate::layout::Rect)>,
    pub fades: Vec<(String, [f64; 2])>,
}

pub struct Host {
    pub window: Retained<NSWindow>,
    pub gpui: Retained<NSView>,
    content: Retained<NSView>,
    backdrop: Retained<NSVisualEffectView>,
    viewer: Retained<NSView>,
    pub viewer_rect: Rc<Cell<Option<crate::layout::Rect>>>,
    /// Studio 3D views: 1, 2 or 4 panes. With more than one, `viewer_rect`
    /// is the first pane and `viewer_tiles` holds every pane (the host
    /// places the others' views), in content coordinates, top-left origin.
    pub viewer_split: Cell<u8>,
    pub viewer_tiles: Rc<std::cell::RefCell<Vec<crate::layout::Rect>>>,
    /// Whether the viewer slot's bottom-left and bottom-right corners are its
    /// panel's (a Studio 3D split's first pane can stop short of one).
    pub viewer_corners: Cell<[bool; 2]>,
    pub splitter_focus: bool,
    pub keyboard_control_focus: Cell<bool>,
    /// The keyboard moved the focus (Tab) since the last press of a button:
    /// a focused control then takes Space and Return; after a click, Space
    /// is the editor's (play), as in Electron.
    pub keyboard_navigated: Cell<bool>,
    pub extension_toolbar_context: Cell<bool>,
    pub canvas_focus: Cell<bool>,
    vector_points: Cell<bool>,
    /// The Select segment's symbol and title for the timeline's edit tool
    /// (`select_timeline_tool`), kept for when the toolbar is redrawn.
    timeline_tool: RefCell<(&'static str, String)>,
    pub studio_flying: Rc<Cell<bool>>,
    flowchart: Option<flowchart::Popover>,
    /// The Agent composer's chooser while it is open (PM-727).
    chooser: Option<agent_chooser::Chooser>,
    layer: metal::MetalLayer,
    viewer_transform: Option<([f64; 2], Option<f64>, [f64; 2])>,
    viewer_raster: Option<(SlotGeometry, f64, [f64; 2])>,
    viewer_cover: Option<(metal::MetalLayer, SlotGeometry, f64, [f64; 2])>,
    /// Target geometry and view transform that the hidden staging layer is
    /// rendering while `viewer_cover` slides at 120Hz.
    viewer_staged: Option<(SlotGeometry, f64, [f64; 2])>,
    /// The drawable's window onto the zoomed canvas ([`viewer_window`]), set
    /// before the drawable size so its observers read the matching window.
    pub viewer_crop: Rc<Cell<Option<[u32; 4]>>>,
    /// Last published viewer geometry (`Some(None)` = hidden); `None` before the first frame.
    last_geometry: Option<Option<SlotGeometry>>,
    _toolbar: Retained<NSToolbar>,
    export_activity: Option<ExportActivity>,
    /// What the toolbar's Agent item shows, and the timer that turns its
    /// working ring.
    agent_status: AgentStatus,
    agent_timer: Option<Retained<objc2_foundation::NSTimer>>,
    agent_presence_generation: Rc<Cell<u64>>,
    agent_effect_frames: Rc<Cell<u64>>,
    /// What the toolbar's task pill shows, and the timer that turns its
    /// arc while the share is unknown.
    task_status: Option<TaskStatus>,
    shown_task_status: Option<TaskStatus>,
    receiving_drops: usize,
    task_timer: Option<Retained<objc2_foundation::NSTimer>>,
    _delegate: Retained<ToolbarDelegate>,
    ext_toolbar_items: Vec<ExtensionToolbarItem>,
    control_toolbar_items: Vec<ExtensionToolbarItem>,
    control_toolbar_spacers: Vec<ToolbarSpacer>,
    ext_toolbar_mods: Vec<ExtensionToolbarMod>,
    control_toolbar_mods: Vec<ExtensionToolbarMod>,
    control_toolbar_order: Option<Vec<String>>,
    control_toolbar_hidden: Vec<String>,
    hide_extension_items: bool,
    control_toolbar_centered: Option<Vec<String>>,
    control_styles: ControlStyleRegistry,
    /// The registry as the window gave it, before panel state was bound in.
    unbound_controls: ControlStyleRegistry,
    /// The panels docked in this window: a mounted control with
    /// `stateKey: "panels.<id>"` shows lit while its panel is docked.
    open_panels: std::collections::BTreeSet<String>,
    selected_tool: RefCell<String>,
    disabled_tools: RefCell<std::collections::BTreeSet<String>>,
    shape_variant: RefCell<String>,
    _target: Retained<Target>,
    observer: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    registration: Option<gpui_macos::composition::CompositionRegistration>,
    monitor: Option<Retained<AnyObject>>,
    /// The keyboard and mouse monitor's handler: a key the app sends itself
    /// (`synthetic_key`) goes through it as AppKit sends the person's.
    key_monitor: Option<block2::RcBlock<dyn Fn(std::ptr::NonNull<NSEvent>) -> *mut NSEvent>>,
    resolver: Resolver,
    /// Extension rows, kept apart so a new keymap replaces only the base.
    contributed: Vec<crate::keyboard::Binding>,
    /// The next key pressed goes to Settings › Shortcuts, not to a command.
    recording: bool,
    events: HashMap<u64, Retained<NSEvent>>,
    /// Keys posted for replay and not yet replayed, by token: a flush
    /// takes them back and hands them over at once.
    in_flight: HashMap<u64, Retained<NSEvent>>,
    /// Keys typed while a text field had the keyboard: replayed after it
    /// lost it, they go nowhere rather than act as shortcuts.
    typed: std::collections::HashSet<u64>,
    /// Commands owed when a held key comes up, by key code ([`Host::on_release`]).
    releases: Rc<RefCell<HashMap<u16, Command>>>,
    /// Pending keys that came up before their command was answered.
    up_early: std::collections::HashSet<u64>,
    next_token: u64,
    sender: async_channel::Sender<Command>,
    pub tokens: Tokens,
    pub palette: Rc<RefCell<Popup>>,
    pub fields: Rc<RefCell<Popup>>,
    base_choices: Vec<Choice>,
    /// Commands contributed at runtime, listed in the palette after built-ins.
    pub contributed_choices: Vec<Choice>,
    /// Rectangles of panel bodies a native surface below GPUI draws.
    pub native_panels: Rc<RefCell<Vec<(String, crate::layout::Rect)>>>,
    pub native_panel_clips: Rc<RefCell<Vec<(String, crate::layout::Rect)>>>,
    pub native_panel_fades: Rc<RefCell<Vec<(String, [f64; 2])>>>,
    staged_native_panels: RefCell<Option<NativePanelGeometry>>,
    /// Keeps web panels in sync with resolved appearance and accessibility.
    /// Restyles the window's WebKit pages: the window's tokens and look
    /// (both appearances come from the look).
    pub native_style: Option<Rc<dyn Fn(&Tokens, &crate::theme::Look)>>,
    /// The look the window shows (`Editor::apply_look`).
    pub look: crate::theme::Look,
    /// Reports whether `native_present` has pending geometry/visibility work.
    pub native_pending: Option<Rc<dyn Fn() -> bool>>,
    /// Runs inside the composition transaction, with the window size.
    pub native_present: Option<Rc<dyn Fn(f64, f64) -> bool>>,
    /// Native views to expose in reading order after GPUI's.
    pub native_accessibility: Vec<Retained<NSView>>,
    /// The project this window showed when the app last ran, and whether the
    /// system keeps documents open across quits (NSQuitAlwaysKeepsWindows).
    pub restored_project: Option<(String, bool)>,
    /// This window was in front when the app last ran: its project opens
    /// first, the other restored windows' after its first frame
    /// (`front_restoring`).
    pub restored_front: bool,
    /// The pages (Settings, the Store) open in this window's strip at the
    /// last quit, which open again behind the project.
    pub restored_pages: Vec<String>,
    /// The one of them that showed over the project at the last quit.
    pub restored_shown_page: Option<String>,
    /// The restored project's name as the window last showed it.
    pub restored_name: Option<String>,
    menu_state: RefCell<Option<MenuState>>,
    /// The open Save Workspace sheet (kept alive while attached).
    sheet: RefCell<Option<Sheet>>,
    /// The open Workspace Definition sheet, kept alive while it shows.
    definition: RefCell<Option<Retained<DefinitionTarget>>>,
    /// Title and subtitle of the toolbar's document item.
    /// The document's name and state line (`document_subtitle`).
    document: RefCell<(String, String)>,
    /// The toolbar's project tabs, their width, and what they last showed.
    tabs: Retained<NSView>,
    tabs_width: Retained<NSLayoutConstraint>,
    /// The tabs last drawn and the room they were laid out in.
    /// What the strip last drew: its tabs and pages, its room, and which tabs
    /// carried the attention mark (a mark alone redraws it).
    tabs_shown: RefCell<(Vec<Tab>, f64, Vec<isize>)>,
    /// A storyboard shows: its board runs under the bar, and the strip floats
    /// over it in one glass group in the bar's middle.
    tabs_float: Cell<bool>,
    /// The Home button, project name and project menu settings
    /// (`chrome.toolbar` home / projectTitle / projectMenu).
    title_override: RefCell<crate::control_plane::ToolbarOverride>,
    /// The Settings gear shown in the title bar while the toolbar is hidden:
    /// Settings is always reachable at the top right.
    settings_accessory: RefCell<Option<Retained<NSTitlebarAccessoryViewController>>>,
    /// The window's main-state observations (the strip's quieter look).
    window_observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    /// Home shows over the docks (`set_home`).
    home: Cell<bool>,
    /// Whether a project is open and whether its Agent panel is in view.
    agent_button_context: Cell<(bool, bool)>,
    /// The pages open in the strip (Settings, the Store: id and title) and
    /// the one showing over the project, if any (`set_pages`).
    pages: RefCell<(Vec<(String, String)>, Option<usize>)>,
    /// Home's sidebar material, under the GPUI view while Home shows.
    sidebar: RefCell<Option<Retained<NSView>>>,
}
/// Static palette rows: every menu command (including display-only menus,
/// tools, rows with arguments and the commands that have no menu row here)
/// plus workspace presets. Dynamic rows are added when it opens.
fn base_choices() -> Vec<Choice> {
    menu::palette_rows()
        .into_iter()
        // A row is listed under the menu it lives in.
        .map(|(title, command, label)| Choice::new(label, command).within(title))
        .collect()
}
/// Palette command → shortcut glyphs, preferring menu accelerators, then the
/// first non-Control W1 chord (the Control aliases are the same command).
fn shortcut_glyphs() -> HashMap<String, String> {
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
impl Host {
    pub fn install(
        w: &gpui::Window,
        device: &metal::Device,
        t: Tokens,
    ) -> (Rc<RefCell<Self>>, async_channel::Receiver<Command>) {
        let mtm = MainThreadMarker::new().unwrap();
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(w).unwrap().as_raw()
        else {
            panic!("macOS required")
        };
        let gpui: Retained<NSView> =
            unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
        let window = gpui.window().unwrap();
        let content = window.contentView().unwrap();
        appearance(&window, &t);
        // The editor keeps the keyboard from the start (Electron's window
        // has it): AppKit otherwise gives a window that becomes key to the
        // first field or control it finds, and Space and the timeline's
        // keys go there until a click on the editor takes the keyboard back.
        window.setInitialFirstResponder(Some(&gpui));
        window.makeFirstResponder(Some(&gpui));
        window.setTitle(&NSString::from_str("Untitled"));
        window.setSubtitle(&NSString::from_str(""));
        editor_window_tabbing(&window);
        // Frames, tabs and workspaces restore from the shell session (multiple
        // windows); AppKit's autosave name is one-per-window and would collide.
        window.setRestorable(false);
        window.setMinSize(NSSize::new(
            t.metrics.min_width as f64,
            t.metrics.min_height as f64,
        ));
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
        let (tx, rx) = async_channel::unbounded();
        ROUTES.with(|r| {
            r.borrow_mut().insert(window.windowNumber(), tx.clone());
        });
        let target = Target::new(
            mtm,
            TOOLBAR.iter().map(|s| (s.to_string(), vec![])).collect(),
            Some(tx.clone()),
        );
        let delegate = ToolbarDelegate::new(mtm, target.clone(), t.clone());
        // One identifier per window: AppKit repeats an insert or a remove in
        // every toolbar that shares an identifier, and each window adds and
        // removes its own items (Panels on Home, extension strips).
        static TOOLBARS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let toolbar = NSToolbar::initWithIdentifier(
            NSToolbar::alloc(mtm),
            &NSString::from_str(&format!(
                "pm.native.main.{}",
                TOOLBARS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            )),
        );
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        toolbar.setCenteredItemIdentifiers(&objc2_foundation::NSSet::from_retained_slice(&[
            NSString::from_str("tools"),
        ]));
        window.setToolbar(Some(&toolbar));
        // The regular unified bar at the system's own height, spacing and
        // control size; nothing is hand-packed.
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        let viewer = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        viewer.setWantsLayer(true);
        viewer.setAccessibilityElement(true);
        viewer.setAccessibilityRole(Some(&NSString::from_str("AXImage")));
        viewer.setAccessibilityLabel(Some(&NSString::from_str("Viewer")));
        viewer.setAccessibilityIdentifier(Some(&NSString::from_str("shell.viewer")));
        let layer = metal::MetalLayer::new();
        layer.set_device(device);
        layer.set_pixel_format(metal::MTLPixelFormat::RGBA16Float);
        layer.set_opaque(true);
        layer.set_presents_with_transaction(true);
        unsafe {
            let _: () = msg_send![&*viewer,setLayer:layer.as_ptr() as *mut AnyObject];
            let _: () = msg_send![layer.as_ptr() as *mut AnyObject,setWantsExtendedDynamicRangeContent:true];
        }
        if let Some(l) = viewer.layer() {
            l.setBackgroundColor(Some(&native_color(t.viewer_surround()).CGColor()));
        }
        content.addSubview_positioned_relativeTo(&viewer, NSWindowOrderingMode::Below, Some(&gpui));
        let backdrop = backdrop(mtm, &content);
        ground(&window, &backdrop, &t);
        let choices = base_choices();
        let palette = Popup::new(&window, &t, Surface::Palette, choices.clone(), tx.clone());
        palette.borrow_mut().shortcuts = shortcut_glyphs();
        let fields = Popup::new(&window, &t, Surface::Menu, field_choices(), tx.clone());
        let (tabs, tabs_width) = (
            delegate.ivars().tabs.clone(),
            delegate.ivars().tabs_width.clone(),
        );
        let host = Rc::new(RefCell::new(Self {
            window,
            gpui: gpui.clone(),
            content,
            backdrop,
            viewer,
            viewer_rect: Rc::new(Cell::new(None)),
            viewer_split: Cell::new(1),
            viewer_tiles: Rc::default(),
            viewer_corners: Cell::new([true, true]),
            splitter_focus: false,
            keyboard_control_focus: Cell::new(false),
            keyboard_navigated: Cell::new(false),
            extension_toolbar_context: Cell::new(false),
            canvas_focus: Cell::new(false),
            vector_points: Cell::new(false),
            timeline_tool: RefCell::new((TOOLS[0].1, TOOLS[0].2.to_owned())),
            studio_flying: Rc::new(Cell::new(false)),
            flowchart: None,
            chooser: None,
            layer,
            viewer_transform: None,
            viewer_raster: None,
            viewer_cover: None,
            viewer_staged: None,
            viewer_crop: Rc::new(Cell::new(None)),
            last_geometry: None,
            _toolbar: toolbar,
            export_activity: None,
            agent_status: AgentStatus::default(),
            task_status: None,
            shown_task_status: None,
            receiving_drops: 0,
            task_timer: None,
            agent_timer: None,
            agent_presence_generation: Rc::new(Cell::new(0)),
            agent_effect_frames: Rc::new(Cell::new(0)),
            _delegate: delegate,
            ext_toolbar_items: Vec::new(),
            control_toolbar_items: Vec::new(),
            control_toolbar_spacers: Vec::new(),
            ext_toolbar_mods: Vec::new(),
            control_toolbar_mods: Vec::new(),
            control_toolbar_order: None,
            control_toolbar_hidden: Vec::new(),
            hide_extension_items: false,
            control_toolbar_centered: None,
            control_styles: ControlStyleRegistry::default(),
            unbound_controls: ControlStyleRegistry::default(),
            open_panels: Default::default(),
            selected_tool: RefCell::new("toolSelect".into()),
            disabled_tools: RefCell::default(),
            shape_variant: RefCell::new("rect".into()),
            _target: target,
            observer: None,
            registration: None,
            monitor: None,
            key_monitor: None,
            resolver: Resolver::with(crate::keymap::current()),
            contributed: vec![],
            recording: false,
            events: HashMap::new(),
            in_flight: HashMap::new(),
            typed: Default::default(),
            releases: Default::default(),
            up_early: Default::default(),
            next_token: 0,
            sender: tx,
            tokens: t,
            palette,
            fields,
            base_choices: choices,
            contributed_choices: vec![],
            native_panels: Rc::default(),
            native_panel_clips: Rc::default(),
            native_panel_fades: Rc::default(),
            staged_native_panels: RefCell::default(),
            native_style: None,
            look: Default::default(),
            native_pending: None,
            native_present: None,
            native_accessibility: vec![],
            restored_project: None,
            restored_front: false,
            restored_pages: Vec::new(),
            restored_shown_page: None,
            restored_name: None,
            menu_state: RefCell::new(None),
            sheet: RefCell::new(None),
            definition: RefCell::new(None),
            document: RefCell::new(("Untitled".into(), String::new())),
            tabs,
            tabs_width,
            tabs_shown: RefCell::default(),
            tabs_float: Cell::new(false),
            title_override: RefCell::default(),
            settings_accessory: RefCell::new(None),
            window_observers: Vec::new(),
            home: Cell::new(false),
            agent_button_context: Cell::default(),
            pages: RefCell::default(),
            sidebar: RefCell::new(None),
        }));
        HOSTS.with(|h| {
            h.borrow_mut()
                .insert(host.borrow().window.windowNumber(), Rc::downgrade(&host))
        });
        host.borrow()._target.ivars().host.replace(Rc::downgrade(&host));
        let weak = Rc::downgrade(&host);
        let native_rects = host.borrow().native_panel_clips.clone();
        let reg = gpui_macos::composition::register_tracked(
            &gpui,
            Rc::new(move || {
                weak.upgrade()
                    .map_or(gpui_macos::composition::SlotChange::Unchanged, |h| {
                        h.borrow_mut().present()
                    })
            }),
            // The viewer view below only shows pixels: GPUI paints a hole over it
            // but owns the pointer there, for gizmos and viewer controls. Native
            // panel bodies (extension pages) take their own events.
            Rc::new(move |p| {
                !native_rects
                    .borrow()
                    .iter()
                    .any(|(_, r)| r.contains(p.x as f32, p.y as f32))
            }),
        );
        let weak = Rc::downgrade(&host);
        gpui_macos::composition::set_pending(
            &gpui,
            // A host that is being changed (borrowed) is asked again by the
            // frame that presents it.
            Rc::new(move || {
                weak.upgrade()
                    .is_some_and(|h| h.try_borrow().is_ok_and(|h| h.pending()))
            }),
        );
        host.borrow_mut().registration = Some(reg);
        let weak = Rc::downgrade(&host);
        let handler =
            block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                let e = unsafe { event.as_ref() };
                if REPLAYING.with(|b| b.get()) {
                    return event.as_ptr();
                }
                if let Some(host) = weak.upgrade() {
                    if e.r#type() == NSEventType::FlagsChanged {
                        if let Ok(h) = host.try_borrow()
                            && let Ok(mut palette) = h.palette.try_borrow_mut()
                            && palette.model.open
                        {
                            palette.set_cmd_held(spotlight::command_held(e.modifierFlags()));
                        }
                        return event.as_ptr();
                    }
                    if consumes_dismissed_gesture(e) {
                        return std::ptr::null_mut();
                    }
                    // PM-465: input is handled in the order it arrived. A
                    // press made while keys still wait their turn (⌘T whose
                    // command the editor has not answered yet, behind a slow
                    // frame) joins their queue, with the rest of its gesture:
                    // a click after ⌘T acts with the Text tool.
                    if is_pointer(e) && !ORDERED.with(|o| o.get()) {
                        let mut h = host.borrow_mut();
                        if e.windowNumber() == h.window.windowNumber() && h.resolver.busy() {
                            h.next_token += 1;
                            let token = h.next_token;
                            h.events
                                .insert(token, unsafe { Retained::retain(event.as_ptr()).unwrap() });
                            let effects = h.resolver.submit(Key {
                                token,
                                chord: POINTER.into(),
                                field: false,
                                repeat: false,
                                up: false,
                                compat: false,
                            });
                            h.effects(effects);
                            return std::ptr::null_mut();
                        }
                    }
                    // Drags and the right button's release only take a turn.
                    if matches!(
                        e.r#type(),
                        NSEventType::LeftMouseDragged
                            | NSEventType::RightMouseUp
                            | NSEventType::RightMouseDragged
                    ) {
                        return event.as_ptr();
                    }
                    // Every release of the button is told to the session, which
                    // ends a pointer gesture whose own view never heard it (it
                    // was drawn again, or covered, while held).
                    if e.r#type() == NSEventType::LeftMouseUp {
                        host.borrow().send_command("pointerReleased", vec![]);
                        return event.as_ptr();
                    }
                    let (palette, fields, window, splitter_focus, gpui) = {
                        let h = host.borrow();
                        (
                            h.palette.clone(),
                            h.fields.clone(),
                            h.window.clone(),
                            h.splitter_focus,
                            h.gpui.clone(),
                        )
                    };
                    if matches!(
                        e.r#type(),
                        NSEventType::LeftMouseDown | NSEventType::RightMouseDown
                    ) {
                        for popup in [&palette, &fields] {
                            let mut popup = popup.borrow_mut();
                            if !popup.model.open {
                                continue;
                            }
                            match menu_input::press_response(popup.press(e)) {
                                Response::Pass => {}
                                Response::DismissAndPass => popup.dismiss(false),
                                Response::DismissAndConsume => {
                                    popup.hide();
                                    DISMISSED_MENU_BUTTONS.with(|buttons| {
                                        buttons.set(buttons.get() | (1 << e.buttonNumber()));
                                    });
                                    return std::ptr::null_mut();
                                }
                            }
                        }
                        // Keys typed before this press reach the text first:
                        // the press may take the keyboard from it (a click
                        // elsewhere, a toolbar tool), and keys replayed after
                        // that would land on the canvas as shortcuts.
                        if e.windowNumber() == window.windowNumber() {
                            Host::flush_typing(&host);
                        }
                        host.borrow().keyboard_navigated.set(false);
                        if e.r#type() == NSEventType::RightMouseDown
                            && e.windowNumber() == window.windowNumber()
                        {
                            let h = host.borrow();
                            if h.extension_toolbar_context.get() {
                                let p = gpui.convertPoint_fromView(e.locationInWindow(), None);
                                let y = if gpui.isFlipped() { p.y } else { gpui.bounds().size.height - p.y };
                                if y >= 0. && y < f64::from(h.toolbar_inset()) {
                                    h.send_command("shellToolbarContextMenu", vec![p.x.into(), y.into()]);
                                    DISMISSED_MENU_BUTTONS.with(|buttons| {
                                        buttons.set(buttons.get() | (1 << e.buttonNumber()));
                                    });
                                    return std::ptr::null_mut();
                                }
                            }
                        }
                        // A press on the window's own content (a timeline, a
                        // canvas, a list), not on a hosted control or inside
                        // an extension panel, takes the keyboard back from a
                        // hosted text field or from the extensions' shared
                        // page: ⌘Z and the other shortcuts reach the project,
                        // not the field or the panel a person left.
                        if e.windowNumber() == window.windowNumber() {
                            let page = objc2::runtime::AnyClass::get(c"WKWebView");
                            let editing = window.firstResponder().is_some_and(|r| unsafe {
                                msg_send![&*r, isKindOfClass: NSTextView::class()]
                                    || page.is_some_and(|page| msg_send![&*r, isKindOfClass: page])
                            });
                            let content = window
                                .contentView()
                                .and_then(|v| v.hitTest(e.locationInWindow()));
                            if editing && content.is_some_and(|hit| std::ptr::eq(&*hit, &*gpui)) {
                                window.makeFirstResponder(Some(&gpui));
                            }
                        }
                        // A press anywhere but on the text being edited (the
                        // timeline, the viewer, a control, another panel)
                        // gives the editor the keyboard back, as a click away
                        // from a field does in Electron: Space then plays.
                        if e.windowNumber() == window.windowNumber() {
                            let gpui = host.borrow().gpui.clone();
                            if click_leaves_text(&window, &gpui, e) {
                                window.makeFirstResponder(Some(&gpui));
                            }
                        }
                        return event.as_ptr();
                    }
                    if e.r#type() == NSEventType::KeyUp {
                        let mut h = host.borrow_mut();
                        let owed = h.releases.borrow_mut().remove(&e.keyCode());
                        if let Some(command) = owed {
                            let _ = h.sender.try_send(command);
                        }
                        // A tap can be over before its command is answered.
                        let pending: Vec<u64> = h
                            .events
                            .iter()
                            .filter(|(_, down)| down.keyCode() == e.keyCode())
                            .map(|(token, _)| *token)
                            .collect();
                        h.up_early.extend(pending);
                    }
                    // A window capture in progress hears its own window's
                    // plain Escape (cancel) and Return (attach) before
                    // anything else (the editor keeps the keyboard meanwhile).
                    if crate::region_pick::key(e) {
                        return std::ptr::null_mut();
                    }
                    if e.r#type() == NSEventType::KeyDown {
                        let key = chord(e);
                        if let Some(sheet) = host.borrow().sheet.borrow().as_ref()
                            && e.windowNumber() == sheet.window.windowNumber()
                            && matches!(key.as_str(), "tab" | "shift+tab")
                        {
                            sheet.tab(key == "shift+tab");
                            return std::ptr::null_mut();
                        }
                    }
                    if e.r#type() == NSEventType::KeyDown {
                        let key = chord(e);
                        let mut h = host.borrow_mut();
                        // The chooser keeps its keys (⌘1…⌘9, the arrows,
                        // Return, Escape) from the editor's keymap; typing
                        // goes on to its search field. Escape is its from
                        // any window: it closes the chooser, not the panel.
                        if let Some(chooser) = h.chooser.as_ref().filter(|c| c.takes(e, &key)) {
                            let chooser_key = key.starts_with("cmd+")
                                || matches!(key.as_str(), "escape" | "up" | "down" | "enter");
                            if chooser_key && chooser.key(&key) {
                                return std::ptr::null_mut();
                            }
                            return event.as_ptr();
                        }
                        if h.flowchart.as_ref().is_some_and(|p| {
                            p.owns_event(e)
                                || (h.flowchart_open() && e.windowNumber() == window.windowNumber())
                        }) && (key == "escape"
                            || (key == "tab"
                                && !NSApplication::sharedApplication(h.window.mtm())
                                    .isFullKeyboardAccessEnabled()))
                        {
                            h.close_flowchart();
                            return std::ptr::null_mut();
                        }
                    }
                    for popup in [&palette, &fields] {
                        let mut p = popup.borrow_mut();
                        if e.r#type() == NSEventType::KeyDown
                            && (e.windowNumber() == p.window.windowNumber()
                                || e.windowNumber() == p.parent.windowNumber())
                            && p.handle_quick_pick(e)
                        {
                            return std::ptr::null_mut();
                        }
                        if p.model.open
                            && e.windowNumber() == p.parent.windowNumber()
                            && e.r#type() == NSEventType::KeyDown
                        {
                            match chord(e).as_str() {
                                "escape" if p.model.grouped => p.key("escape", e.isARepeat()),
                                "escape" => p.hide(),
                                // Keep Return in the palette even if AppKit
                                // sends it to the editor window.
                                "enter" if p.surface == Surface::Palette => {
                                    p.key("enter", e.isARepeat())
                                }
                                _ => continue,
                            }
                            return std::ptr::null_mut();
                        }
                        if e.windowNumber() == p.window.windowNumber() && p.model.open {
                            if p.search
                                .currentEditor()
                                .is_some_and(|r| unsafe { msg_send![&*r, hasMarkedText] })
                            {
                                return event.as_ptr();
                            }
                            if e.r#type() == NSEventType::KeyDown {
                                let key = chord(e);
                                if matches!(
                                    key.as_str(),
                                    "up" | "down"
                                        | "home"
                                        | "end"
                                        | "enter"
                                        | "escape"
                                        | "tab"
                                        | "shift+tab"
                                ) || (key == "space" && (p.row_focus || !p.searchable))
                                    || (matches!(key.as_str(), "left" | "right")
                                        && (p.owns_submenu_arrow(&key)
                                            || (p.model.has_provider_headers()
                                                && (p.row_focus || !p.searchable))))
                                {
                                    p.key(&key, e.isARepeat());
                                    return std::ptr::null_mut();
                                }
                            }
                            return event.as_ptr();
                        }
                    }
                    // Settings › Shortcuts is taking a key: it comes from
                    // whichever of the app's windows is key (Settings is its own).
                    if e.r#type() == NSEventType::KeyDown && host.borrow().recording {
                        let key = chord(e);
                        let mut h = host.borrow_mut();
                        h.recording = false;
                        h.send_command("shortcuts.recorded", vec![serde_json::json!(key)]);
                        return std::ptr::null_mut();
                    }
                    if e.windowNumber() != window.windowNumber() {
                        return event.as_ptr();
                    }
                    if host.borrow().studio_flying.get() {
                        // Fly mode is modal for the editor window: if an AppKit
                        // control (slider, button, text field) still holds first
                        // responder, restore keyboard delivery to GPUI so WASD
                        // and navigation keys always reach the viewer.
                        let gpui = host.borrow().gpui.clone();
                        let responder = window.firstResponder();
                        if responder.as_deref().is_none_or(|r| {
                            !std::ptr::eq(
                                r as *const _ as *const NSResponder,
                                &*gpui as *const _ as *const NSResponder,
                            )
                        }) {
                            window.makeFirstResponder(Some(&gpui));
                        }
                        return event.as_ptr();
                    }
                    let mut responder = window.firstResponder();
                    // A responder no longer on screen (a hidden page's field, a
                    // closed panel's control, either one's field editor) never
                    // keeps the keyboard: the editor takes it back.
                    if responder.as_deref().is_some_and(stray_responder) {
                        let gpui = host.borrow().gpui.clone();
                        window.makeFirstResponder(Some(&gpui));
                        responder = window.firstResponder();
                    }
                    let name = responder
                        .as_ref()
                        .map(|r| r.class().name().to_string_lossy().to_string())
                        .unwrap_or_default();
                    // WebKit keeps its DOM-first key order; a key the page
                    // leaves comes back through the compat slot (S5).
                    if menu::owns_text_edit(false, &name) {
                        return event.as_ptr();
                    }
                    let chord = chord(e);
                    if e.r#type() == NSEventType::KeyDown {
                        // ⌃Tab shows the next project tab, as in v1 (M029,
                        // M030), when the window has tabs; else, like ⌃F6, it
                        // moves between panels.
                        if matches!(chord.as_str(), "ctrl+tab" | "ctrl+shift+tab")
                            && crate::tabs_mode()
                            && tab_windows(&window).len() > 1
                        {
                            host.borrow().send_command(
                                if chord.contains("shift") {
                                    "previousTab"
                                } else {
                                    "nextTab"
                                },
                                vec![],
                            );
                            return std::ptr::null_mut();
                        }
                        if matches!(
                            chord.as_str(),
                            "ctrl+f6" | "ctrl+shift+f6" | "ctrl+tab" | "ctrl+shift+tab"
                        ) {
                            {
                                let h = host.borrow();
                                h.window.makeFirstResponder(Some(&h.gpui));
                            }
                            host.borrow().send_command(
                                if chord.contains("shift") {
                                    "shellPanelPrevious"
                                } else {
                                    "shellPanelNext"
                                },
                                vec![],
                            );
                            return std::ptr::null_mut();
                        }
                        let canvas_tab =
                            host.borrow().composition_canvas_focused()
                                && (chord == "tab" || chord == "shift+tab" && host.borrow().vector_points.get());
                        if matches!(chord.as_str(), "tab" | "shift+tab")
                            && !name.contains("Text")
                            && !canvas_tab
                        {
                            let h = host.borrow();
                            h.keyboard_navigated.set(true);
                            let reverse = chord == "shift+tab";
                            if !h.advance_toolbar(reverse) {
                                let native = responder.as_ref().is_some_and(|r| {
                                    let hosted_segment =
                                        r.downcast_ref::<SegmentedControl>().is_some_and(|c| {
                                            NSAccessibilityElementProtocol::accessibilityIdentifier(
                                                &**c,
                                            )
                                            .to_string()
                                                != "shell.toolbar.tools"
                                        });
                                    !hosted_segment
                                        && !std::ptr::eq(
                                            &**r as *const _,
                                            &*h.gpui as *const _ as *const NSResponder,
                                        )
                                });
                                h.window.makeFirstResponder(Some(&h.gpui));
                                h.send_command(
                                    if reverse {
                                        "shellFocusPrevious"
                                    } else {
                                        "shellFocusNext"
                                    },
                                    vec![serde_json::json!(native)],
                                );
                            }
                            return std::ptr::null_mut();
                        }
                    }
                    let field = responder.as_ref().is_some_and(|r| unsafe {
                        msg_send![&**r,isKindOfClass:NSTextView::class()]
                    });
                    let control = responder.as_ref().is_some_and(|r| unsafe {
                        msg_send![&**r,isKindOfClass:NSControl::class()]
                    });
                    // A field the person just opened (PM-402): its letters
                    // wait for it rather than firing shortcuts.
                    if e.r#type() == NSEventType::KeyDown {
                        crate::typing::drop_expired();
                        let flags = e.modifierFlags();
                        let text = crate::typing::for_field(
                            &e.charactersIgnoringModifiers().map(|c| c.to_string()).unwrap_or_default(),
                            flags.intersects(
                                NSEventModifierFlags::Command | NSEventModifierFlags::Control,
                            ),
                            &chord,
                        );
                        let retained = || unsafe { Retained::retain(event.as_ptr()).unwrap() };
                        match crate::typing::decide(text, field, crate::typing::held()) {
                            crate::typing::Hold::Held => {
                                crate::typing::hold(retained());
                                return std::ptr::null_mut();
                            }
                            crate::typing::Hold::Release => {
                                if crate::typing::held() {
                                    crate::typing::release(Some(retained()));
                                    return std::ptr::null_mut();
                                }
                                crate::typing::release(None);
                            }
                            crate::typing::Hold::Pass => {}
                        }
                    }
                    if chord == "space"
                        && host.borrow().keyboard_navigated.get()
                        && responder.as_ref().is_some_and(|r| {
                            r.isKindOfClass(SegmentedControl::class())
                                || r.isKindOfClass(PMFlatToolbarButton::class())
                        })
                    {
                        return event.as_ptr();
                    }
                    if passes_straight(
                        &chord,
                        field,
                        host.borrow().keyboard_control_focus.get(),
                        host.borrow().keyboard_navigated.get(),
                        splitter_focus,
                        control,
                    ) {
                        return event.as_ptr();
                    }
                    // P-TEXT: composition keystrokes belong to the OS input method.
                    // Never queue/replay a key that changes an active marked range.
                    if field
                        && responder
                            .as_ref()
                            .is_some_and(|r| unsafe { msg_send![&**r, hasMarkedText] })
                    {
                        return event.as_ptr();
                    }
                    let mut h = host.borrow_mut();
                    h.next_token += 1;
                    let token = h.next_token;
                    let key = Key {
                        token,
                        chord,
                        field,
                        repeat: e.isARepeat(),
                        up: e.r#type() == NSEventType::KeyUp,
                        compat: false,
                    };
                    if field {
                        h.typed.insert(token);
                    }
                    h.events
                        .insert(token, unsafe { Retained::retain(event.as_ptr()).unwrap() });
                    let effects = h.resolver.submit(key);
                    h.effects(effects);
                    return std::ptr::null_mut();
                }
                event.as_ptr()
            });
        host.borrow_mut().monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown
                    | NSEventMask::KeyUp
                    | NSEventMask::FlagsChanged
                    | NSEventMask::LeftMouseDown
                    | NSEventMask::LeftMouseUp
                    | NSEventMask::LeftMouseDragged
                    | NSEventMask::RightMouseDown
                    | NSEventMask::RightMouseUp
                    | NSEventMask::RightMouseDragged,
                &handler,
            )
        };
        host.borrow_mut().key_monitor = Some(handler.clone());
        let sender = host.borrow().sender.clone();
        let changed = block2::RcBlock::new(
            move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                let _ = sender.try_send(Command {
                    name: "shellAppearanceChanged".into(),
                    args: vec![],
                    token: None,
                });
            },
        );
        let observer = unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                    None,
                    Some(&objc2_foundation::NSOperationQueue::mainQueue()),
                    &changed,
                )
        };
        host.borrow_mut().observer = Some(observer);
        // The strip's ink and pill are quieter in a background window.
        let restyle = {
            let (strip, home) = {
                let host = host.borrow();
                (host.tabs.clone(), host._delegate.ivars().home.clone())
            };
            block2::RcBlock::new(
                move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                    home.restyle();
                    for tab in strip_tabs(&strip) {
                        tab.restyle();
                    }
                    sync_context_menus();
                },
            )
        };
        // Brought forward by a tab while the app is inactive: no activation
        // follows, so the window is told to redraw its strip itself.
        let shown = {
            let (window, sender) = {
                let host = host.borrow();
                (host.window.clone(), host.sender.clone())
            };
            block2::RcBlock::new(
                move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                    hide_system_tab_bar(&window);
                    sync_context_menus();
                    let _ = sender.try_send(Command {
                        name: "shellTabShown".into(),
                        args: vec![],
                        token: None,
                    });
                },
            )
        };
        let observer = unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(&NSString::from_str(TAB_SHOWN)),
                    Some(&host.borrow().window),
                    None,
                    &shown,
                )
        };
        host.borrow_mut().window_observers.push(observer);
        // A key held while the window stops being key never comes up here.
        let released = {
            let (releases, sender) = {
                let host = host.borrow();
                (host.releases.clone(), host.sender.clone())
            };
            block2::RcBlock::new(
                move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                    for (_, command) in releases.borrow_mut().drain() {
                        let _ = sender.try_send(command);
                    }
                },
            )
        };
        let observer = unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidResignKeyNotification),
                    Some(&host.borrow().window),
                    None,
                    &released,
                )
        };
        host.borrow_mut().window_observers.push(observer);
        for name in unsafe {
            [
                NSWindowDidBecomeMainNotification,
                NSWindowDidResignMainNotification,
            ]
        } {
            let observer = unsafe {
                objc2_foundation::NSNotificationCenter::defaultCenter()
                    .addObserverForName_object_queue_usingBlock(
                        Some(name),
                        Some(&host.borrow().window),
                        None,
                        &restyle,
                    )
            };
            host.borrow_mut().window_observers.push(observer);
        }
        // Full-screen chrome can move without a content-view resize.
        // Switch the window ground to opaque + non-transparent titlebar in
        // fullscreen so macOS's sliding menu-bar/toolbar overlay covers the
        // panel headers cleanly instead of bleeding through transparently.
        for (name, fullscreen) in unsafe {
            [
                (NSWindowWillEnterFullScreenNotification, true),
                (NSWindowDidEnterFullScreenNotification, true),
                (NSWindowWillExitFullScreenNotification, false),
                (NSWindowDidExitFullScreenNotification, false),
            ]
        } {
            let sender = host.borrow().sender.clone();
            let weak_host = Rc::downgrade(&host);
            let fullscreen_changed = block2::RcBlock::new(
                move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                    if let Some(host) = weak_host.upgrade()
                        && let Ok(h) = host.try_borrow()
                    {
                        apply_ground_with_controls(
                            &h.window,
                            &h.backdrop,
                            &h.tokens,
                            fullscreen,
                            &h.control_styles,
                        );
                        style_fullscreen_toolbar(&h.window, &h.tabs, &h.tokens, fullscreen);
                    }
                    let _ = sender.try_send(Command {
                        name: "shellFullscreenChanged".into(),
                        args: vec![],
                        token: None,
                    });
                },
            );
            let observer = unsafe {
                objc2_foundation::NSNotificationCenter::defaultCenter()
                    .addObserverForName_object_queue_usingBlock(
                        Some(name),
                        Some(&host.borrow().window),
                        None,
                        &fullscreen_changed,
                    )
            };
            host.borrow_mut().window_observers.push(observer);
        }
        (host, rx)
    }
    fn effects(&mut self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Dispatch {
                    token,
                    command,
                    args,
                    class,
                } if opens_in_place(&command)
                    && self.menu_state.borrow().is_some()
                    && self.palette.try_borrow_mut().is_ok() =>
                {
                    // The palette opens inside this key press, before the
                    // next key is read: what is typed right after ⌘K lands
                    // in its search field, not in the editor (the trip
                    // through the editor's command queue took a turn).
                    let _ = (args, class);
                    let state = self.menu_state.borrow().clone().unwrap_or_default();
                    // Development builds: key press to an open, accepting palette.
                    let pressed = self.events.get(&token).map(|e| e.timestamp());
                    self.open_palette(&state);
                    if cfg!(debug_assertions)
                        && std::env::var_os("PM_NATIVE_PALETTE_TRACE").is_some()
                        && let Some(pressed) = pressed
                    {
                        let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
                        eprintln!("palette.key_to_open {:.2} ms", (now - pressed) * 1000.);
                    }
                    self.events.remove(&token);
                    // Done: keys queued behind it go on (to the palette, now key).
                    let next = self.resolver.resolve(token, true);
                    self.effects(next);
                }
                Effect::Dispatch {
                    token,
                    command,
                    args,
                    class,
                } => {
                    crate::telemetry::command(&command, pm_telemetry::Via::Shortcut);
                    let _ = self.sender.try_send(Command {
                        name: command,
                        args,
                        token: Some(token),
                    });
                    if class == Class::NeverDeclines {
                        self.events.remove(&token);
                    }
                }
                Effect::Replay(token) => {
                    if let Some(event) = self.events.remove(&token) {
                        self.in_flight.insert(token, event.clone());
                        self._target
                            .ivars()
                            .replays
                            .borrow_mut()
                            .insert(Retained::as_ptr(&event) as usize, token);
                        unsafe {
                            let _: () = msg_send![&*self._target,performSelector:sel!(replayEvent:),withObject:&*event,afterDelay:0.0f64];
                        }
                    }
                }
                Effect::Consumed(token) => {
                    self.events.remove(&token);
                    self.typed.remove(&token);
                }
            }
        }
    }
    fn toolbar_controls(&self) -> Vec<Retained<NSView>> {
        fn collect(view: &NSView, out: &mut Vec<Retained<NSView>>) {
            if view.isHidden()
                || (view.enclosingScrollView().is_some() && view.visibleRect().size.width <= 0.)
            {
                return;
            }
            let control: bool = unsafe { msg_send![view, isKindOfClass: NSControl::class()] };
            if control && view.acceptsFirstResponder() {
                out.push(unsafe { Retained::retain(view as *const _ as *mut _).unwrap() });
            } else {
                for child in view.subviews().to_vec() {
                    collect(&child, out);
                }
            }
        }
        fn toolbar(view: &NSView, out: &mut Vec<Retained<NSView>>) {
            if view.class().name().to_string_lossy().as_ref() == "NSToolbarView" {
                collect(view, out);
            } else {
                for child in view.subviews().to_vec() {
                    toolbar(&child, out);
                }
            }
        }
        let mut out = vec![];
        if let Some(frame) = unsafe { self.content.superview() } {
            toolbar(&frame, &mut out);
        }
        out.sort_by(|a, b| {
            a.convertRect_toView(a.bounds(), None)
                .origin
                .x
                .total_cmp(&b.convertRect_toView(b.bounds(), None).origin.x)
        });
        out
    }
    /// Leave native fields and WebKit when the composition canvas is pressed.
    pub fn focus_canvas(&mut self) {
        self.window.makeFirstResponder(Some(&self.gpui));
        self.keyboard_control_focus.set(false);
        self.splitter_focus = false;
        self.canvas_focus.set(true);
    }
    pub fn focus_toolbar(&self, reverse: bool) -> bool {
        let controls = self.toolbar_controls();
        let control = if reverse {
            controls.last()
        } else {
            controls.first()
        };
        control.is_some_and(|v| self.window.makeFirstResponder(Some(v)))
    }
    fn advance_toolbar(&self, reverse: bool) -> bool {
        let controls = self.toolbar_controls();
        let Some(responder) = self.window.firstResponder() else {
            return self.focus_toolbar(reverse);
        };
        let current = controls
            .iter()
            .position(|v| std::ptr::eq(&**v as *const _ as *const NSResponder, &*responder));
        // An unfocused GPUI surface starts at the toolbar (initial Tab).
        if current.is_none() {
            return false;
        }
        let index = current.unwrap() as isize + if reverse { -1 } else { 1 };
        controls
            .get(index as usize)
            .is_some_and(|v| self.window.makeFirstResponder(Some(v)))
    }
    /// Smoke-only proof for chrome.toolbar home / projectTitle / settings on
    /// the real window host (`PM_TITLE_CHROME_CAPTURE=<dir>` also writes PNGs
    /// of the title bar per stage). Ends back on the default settings.
    pub fn smoke_title_chrome(&mut self) {
        use crate::control_plane::ToolbarOverride;
        let Some(dir) = std::env::var_os("PM_TITLE_CHROME_CAPTURE").map(std::path::PathBuf::from)
        else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        self.window.setSubtitle(objc2_foundation::ns_string!("Edited"));
        *self.tabs_shown.borrow_mut() = Default::default();
        self.sync_tabs();
        let capture = |host: &Self, stage: &str| {
            let Some(root) = host.window.contentView().and_then(|v| unsafe { v.superview() }) else {
                return;
            };
            root.layoutSubtreeIfNeeded();
            let b = root.bounds();
            // The title bar strip only.
            let strip = NSRect::new(
                NSPoint::new(0., if root.isFlipped() { 0. } else { b.size.height - 60. }),
                NSSize::new(b.size.width, 60.),
            );
            let Some(bitmap) = root.bitmapImageRepForCachingDisplayInRect(strip) else {
                return;
            };
            root.cacheDisplayInRect_toBitmapImageRep(strip, &bitmap);
            if let Some(png) = unsafe {
                bitmap.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &objc2_foundation::NSDictionary::new(),
                )
            } {
                let _ = std::fs::write(dir.join(format!("title-{stage}.png")), unsafe {
                    png.as_bytes_unchecked()
                });
            }
        };
        let home_button = |host: &Self| {
            host._delegate
                .ivars()
                .home
                .ivars()
                .label
                .clone()
                .downcast::<NSButton>()
                .expect("Home is a button")
        };
        let settings = |host: &Self| {
            host._delegate
                .make_cached(objc2_foundation::ns_string!("settings"))
                .expect("Settings item")
        };
        let base = ToolbarOverride::default();
        self.apply_toolbar_override(&base);
        capture(self, "default");
        assert!(settings(self).isBordered(), "the gear starts in its glass");

        let mut custom = base.clone();
        custom
            .apply_patch(&serde_json::json!({
                "home": {"icon": "star", "tooltip": "Library", "command": "timeline.toggleSnapping"},
                "projectTitle": {"showSubtitle": false, "showChevron": false},
                "settings": {"glass": false}
            }))
            .unwrap();
        self.apply_toolbar_override(&custom);
        let home = home_button(self);
        assert_eq!(home.toolTip().map(|t| t.to_string()).as_deref(), Some("Library"));
        assert_eq!(
            home.identifier().map(|i| i.to_string()).as_deref(),
            Some("timeline.toggleSnapping"),
            "Home runs the agent's command"
        );
        assert_eq!(home.action(), Some(sel!(extToolbarAct:)));
        let gear = settings(self);
        assert!(!gear.isBordered(), "the gear's glass is off");
        assert!(!gear.isHidden(), "the gear itself stays");
        assert!(gear.view().is_some(), "the glassless gear is a plain button at the bar's icon size");
        capture(self, "custom");

        custom.apply_patch(&serde_json::json!({"home": {"visible": false}})).unwrap();
        self.apply_toolbar_override(&custom);
        assert!(
            !self._delegate.ivars().home.isDescendantOf(&self.tabs),
            "a hidden Home leaves the strip"
        );
        capture(self, "no-home");

        custom.apply_patch(&serde_json::json!({"visible": false})).unwrap();
        self.apply_toolbar_override(&custom);
        {
            let accessory = self.settings_accessory.borrow();
            let controller = accessory.as_ref().expect("the gear moves into the title bar");
            let view = controller.view();
            assert!(
                view.subviews().iter().any(|v| {
                    let id: Retained<NSString> = unsafe { msg_send![&*v, accessibilityIdentifier] };
                    id.to_string() == "shell.titlebar.settings"
                }),
                "the title-bar gear is a Settings button"
            );
        }
        capture(self, "toolbar-hidden");

        self.apply_toolbar_override(&base);
        assert!(self.settings_accessory.borrow().is_none(), "the title-bar gear leaves with the toolbar back");
        assert!(settings(self).isBordered(), "the gear's glass returns");
        assert!(settings(self).view().is_none(), "the stock gear item again");
        let home = home_button(self);
        assert_eq!(home.action(), Some(sel!(act:)));
        assert!(self._delegate.ivars().home.isDescendantOf(&self.tabs));
        capture(self, "reset");
        println!("PASS title chrome: home, project title, settings gear glass and title-bar fallback");

        // Mod Off resets the control registry before the stock toolbar
        // declaration returns. The omitted items are still cached, so both
        // the menu item and the agent button must recover their glass.
        let original = self._target.ivars().toolbar_declaration.borrow().clone();
        let stock_styles = self.control_styles.clone();
        let mut flat = stock_styles.clone();
        flat.apply_preset("after-effects").unwrap();
        self.apply_control_styles(&flat);
        let add = |host: &Self| host._toolbar.items().iter()
            .find(|i| i.itemIdentifier().to_string() == "add").expect("Add item");
        assert!(!add(self).isBordered(), "preset flattens Add");
        assert!(!agent_launcher_button(&self._toolbar).unwrap().isBordered(),
            "preset flattens Agent");
        self.set_toolbar_declaration(Some(vec![
            serde_json::json!({"id":"title","kind":"builtin:title"}),
            serde_json::json!({"id":"tools","kind":"builtin:tools"}),
            serde_json::json!({"id":"export","kind":"builtin:export"}),
        ]));
        assert!(self._toolbar.items().iter().all(|i| i.itemIdentifier().to_string() != "add"));
        assert!(agent_launcher_item(&self._toolbar).is_none());
        self.apply_control_styles(&stock_styles);
        self.set_toolbar_declaration(original);
        let restored = add(self);
        assert!(restored.isBordered() && restored.action().is_none()
            && restored.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>().is_some(),
            "restored Add must be the stock glass menu, not the cached flat button");
        assert!(agent_launcher_button(&self._toolbar).unwrap().isBordered(),
            "restored Agent must wear stock glass");
        capture(self, "source-reset");
        println!("PASS toolbar source reset: omitted Add and Agent regain native glass");
    }
    pub fn smoke_validate(&self) {
        assert!(!self.window.isVisible(), "Smoke window became visible");
        assert!(!self.palette.borrow().window.isVisible());
        assert!(!self.fields.borrow().window.isVisible());
        self.sync_tabs();
        let ids: Vec<_> = self
            ._toolbar
            .items()
            .to_vec()
            .iter()
            .map(|i| i.itemIdentifier().to_string())
            .collect();
        for id in TOOLBAR {
            if id == "home" {
                // Home is the project strip's first cell, not a toolbar item.
                let home = &self._delegate.ivars().home;
                assert!(
                    home.isDescendantOf(&self.tabs),
                    "Home is missing from the project strip"
                );
                assert!(!home.isHidden(), "Home is hidden");
                let button: &NSView = &home.ivars().label;
                let is_button: bool =
                    unsafe { msg_send![button, isKindOfClass: NSButton::class()] };
                assert!(is_button, "Home is not a button");
                assert!(!button.isHidden(), "Home button is hidden");
                let tag: isize = unsafe { msg_send![button, tag] };
                assert_eq!(
                    tag,
                    TOOLBAR.iter().position(|name| *name == id).unwrap() as isize
                );
                continue;
            }
            assert!(
                ids.iter().any(|item| item == id),
                "Missing toolbar item: {id}"
            );
        }
        let tool_item = self._toolbar.items().to_vec().into_iter()
            .find(|item| item.itemIdentifier().to_string() == "tools").expect("Tools");
        let (normal, vector) = self.tool_groups().expect("both tool groups");
        let shows = |view: &NSView| tool_item.view().is_some_and(|v| std::ptr::eq(&*v, view));
        assert!(shows(&normal), "the tool segments are the Tools item's own view");
        for (command, index) in [("toolPen", 1), ("toolCut", 3), ("toolEditPoints", 0)] {
            self.select_tool(command);
            assert!(shows(&vector));
            assert_eq!(vector_segments(&vector).unwrap().selectedSegment(), index);
        }
        self.select_tool("toolSelect");
        assert!(shows(&normal));
        // The Select segment holds the timeline's tools as Shape holds its
        // variants: the same chevron and width, its symbol and check follow.
        assert_eq!(
            normal.widthForSegment(SELECT_SEGMENT),
            normal.widthForSegment(SHAPE_SEGMENT)
        );
        assert!(normal.showsMenuIndicatorForSegment(SELECT_SEGMENT));
        for (tool, title) in [
            ("split", "Select: Blade (C)"),
            ("roll", "Select: Roll"),
            ("selection", "Select (V)"),
        ] {
            self.select_timeline_tool(tool);
            let image = normal
                .imageForSegment(SELECT_SEGMENT)
                .expect("Select symbol");
            assert_eq!(
                image
                    .accessibilityDescription()
                    .map(|d| d.to_string())
                    .as_deref(),
                Some(title)
            );
            let checked: Vec<String> = normal
                .menuForSegment(SELECT_SEGMENT)
                .expect("timeline tools menu")
                .itemArray()
                .to_vec()
                .into_iter()
                .filter(|i| i.state() == NSControlStateValueOn)
                .filter_map(|i| i.representedObject()?.downcast::<NSString>().ok())
                .map(|c| c.to_string())
                .collect();
            assert_eq!(checked, [format!("timeline.tool:{tool}")], "{tool}");
        }
        assert_eq!(
            self.layer.pixel_format(),
            metal::MTLPixelFormat::RGBA16Float
        );
        eprintln!(
            "PASS hidden AppKit initialization: toolbar, pooled search windows, edited state, viewer layer"
        );
    }
    /// Window title, toolbar title and subtitle (`document_subtitle`), the
    /// close-button edited dot and the proxy icon.
    /// The window shows no project (Home alone): titled Home, and never a
    /// project tab. A project's own metadata (`set_document_metadata`) ends it.
    pub fn set_home_title(&self) {
        self.set_aside_title("Home");
    }
    /// A window with no project, titled by what it shows: Home, or the page
    /// in front (a storyboard opened in a window of its own). Never a
    /// project tab.
    pub fn set_aside_title(&self, title: &str) {
        self.set_document_metadata(title, "", false, None);
        HOME_WINDOWS.with(|h| h.borrow_mut().insert(self.window.windowNumber()));
        self.sync_tabs();
    }
    /// The project name the window shows, if it shows one (not Home, nor
    /// the untitled window before a project).
    pub fn shown_project_name(&self) -> Option<String> {
        let title = self.document.borrow().0.clone();
        (!title.is_empty() && title != "Untitled" && title != "Home").then_some(title)
    }
    /// Marks this window's tab while its project asks something the tab
    /// shows only once chosen (a Recover question in a tab behind); every
    /// strip of its group shows the mark.
    pub fn set_attention(&self, on: bool) {
        let number = self.window.windowNumber();
        let changed = ATTENTION.with(|a| {
            let mut a = a.borrow_mut();
            if on { a.insert(number) } else { a.remove(&number) }
        });
        if changed {
            for tab in tab_windows(&self.window) {
                route(tab.windowNumber(), "syncTabs".into());
            }
            route(number, "syncTabs".into());
        }
    }
    /// Whether this window's tab is the one its group shows (or it has no
    /// group).
    pub fn tab_shown(&self) -> bool {
        self.window.tabGroup().is_none_or(|g| {
            g.selectedWindow()
                .is_some_and(|w| w.windowNumber() == self.window.windowNumber())
        })
    }
    pub fn set_document_metadata(
        &self,
        title: &str,
        subtitle: &str,
        edited: bool,
        path: Option<&std::path::Path>,
    ) {
        let was_home = HOME_WINDOWS.with(|h| h.borrow_mut().remove(&self.window.windowNumber()));
        // A tab that showed only Home now holds a project: the group's other
        // strips show its tab.
        if was_home {
            for tab in tab_windows(&self.window) {
                if tab.windowNumber() != self.window.windowNumber() {
                    route(tab.windowNumber(), "syncTabs".into());
                }
            }
        }
        // Every publication (each edit, each selection change) comes here.
        // AppKit lays the title bar out again, and looks the represented
        // file's icon up on disk, on every set even of the same value: only
        // what changed is written.
        let shown = agent_window_title(title, self.agent_status.working);
        if self.window.title().to_string() != shown {
            self.window.setTitle(&NSString::from_str(&shown));
        }
        if self.window.isDocumentEdited() != edited {
            self.window.setDocumentEdited(edited);
        }
        if self.window.subtitle().to_string() != subtitle {
            self.window.setSubtitle(&NSString::from_str(subtitle));
        }
        let path = path.map(|p| p.to_string_lossy().into_owned());
        let represented = self
            .window
            .representedURL()
            .and_then(|url| url.path())
            .map(|p| p.to_string());
        if represented != path {
            let url = path
                .as_deref()
                .map(|p| objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(p)));
            self.window.setRepresentedURL(url.as_deref());
        }
        *self.document.borrow_mut() = (title.into(), subtitle.into());
        self.sync_tabs();
    }
    /// The bar's leading strip, by the "Open projects in" setting: project
    /// tabs (`sync_tab_strip`) or the one project's name (`sync_project_bar`).
    pub fn sync_tabs(&self) {
        if crate::tabs_mode() {
            self.sync_tab_strip()
        } else {
            self.sync_project_bar()
        }
    }
    /// In Tabs mode, the toolbar's tabs are the windows of this
    /// window's tab group (a lone window is one tab), then New Project.
    /// AppKit's own tab bar stays hidden; the group remains the model, so a
    /// tab is selected, closed and moved to its own window exactly as before.
    /// Rebuilt only when the group, a title, an edited state or the selection
    /// changes.
    fn sync_tab_strip(&self) {
        let own = self.window.windowNumber();
        let group = tab_windows(&self.window);
        // Every tab's open pages, this window's first: Settings or the Store
        // opened in one tab stays in the strip whichever tab shows.
        let others: Vec<(isize, Vec<(String, String)>)> = group
            .iter()
            .map(|w| w.windowNumber())
            .filter(|n| *n != own)
            .map(|n| (n, PAGES.with(|p| p.borrow().get(&n).cloned().unwrap_or_default())))
            .collect();
        let page_cells = {
            let own_pages = self.pages.borrow();
            strip_pages(own, &own_pages.0, own_pages.1, &others)
        };
        // The group, by its first window, whatever shows in its windows.
        let strip_group = group.iter().map(|w| w.windowNumber()).min().unwrap_or(0);
        // A window with no project is Home, not a project: it is never a tab
        // (no "Home" tab beside the home button, H3).
        let group: Vec<_> = group
            .into_iter()
            .filter(|w| !HOME_WINDOWS.with(|h| h.borrow().contains(&w.windowNumber())))
            .collect();
        if group.len() > 1 {
            hide_system_tab_bar(&self.window);
        }
        let selected = unsafe {
            let tab_group: *mut AnyObject = msg_send![&*self.window, tabGroup];
            let window: *mut NSWindow = if tab_group.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![tab_group, selectedWindow]
            };
            window.as_ref().map_or(own, |w| w.windowNumber())
        };
        // A hidden tab rebuilds its strip when it comes forward. The
        // visible window alone owns the group's scroll position.
        if selected != own {
            return;
        }
        let tabs: Vec<Tab> = group
            .iter()
            .map(|w| Tab {
                window: w.windowNumber(),
                title: w.title().to_string(),
                edited: w.isDocumentEdited(),
                // On Home or a page the lit item is that: no project tab is.
                selected: !self.aside() && (group.len() == 1 || w.windowNumber() == selected),
                file: w
                    .representedURL()
                    .and_then(|url| url.path())
                    .map(|path| path.to_string()),
            })
            .collect();
        let (mtm, t, target) = (self.window.mtm(), &self.tokens, &self._target);
        let height = t.metrics.control as f64;
        let title_cfg = self.title_override.borrow().clone();
        let home_hidden = title_cfg.home.as_ref().and_then(|h| h.visible) == Some(false);
        let home_width = if home_hidden {
            -TAB_GAP
        } else {
            self._delegate.ivars().home.frame().size.width
        };
        // The tools stay in the middle of the bar however many projects are
        // open: the tabs have what lies between the strip's leading edge and
        // the tools, less Home and New Project.
        let leading = self
            .tabs
            .convertRect_toView(self.tabs.bounds(), None)
            .origin
            .x;
        let tools_item = self
            ._toolbar
            .items()
            .to_vec()
            .into_iter()
            .find(|item| item.itemIdentifier().to_string() == "tools");
        // Home or a page hides the tools but keeps their place: the strip
        // keeps its width as the window moves between a project and a page.
        let tools_placed =
            self.aside() || tools_item.as_ref().is_some_and(|item| !item.isHidden());
        let tools_centered = self
            ._toolbar
            .centeredItemIdentifiers()
            .containsObject(&NSString::from_str("tools"));
        let tools = if tools_placed && tools_centered {
            tools_item
                .and_then(|item| item.view())
                .map_or(0., |view| view.frame().size.width)
        } else {
            0.
        };
        let win_w = self.window.frame().size.width;
        let room = if self.tabs_float.get() {
            (TabLayout::floating_room(win_w, height) - (home_width - height)).max(0.)
        } else if tools_placed
            && tools_centered
            && leading < win_w / 2. - (tools.max(TAB_TOOLS) / 2. + TAB_CLEAR)
        {
            (TabLayout::room(win_w, tools, leading, height) - (home_width - height)).max(0.)
        } else {
            (win_w * 0.28).clamp(TAB_MIN, TAB_MAX).floor()
        };
        // The strip redraws when a page opens, closes or shows as well.
        let mut marked = tabs.clone();
        marked.extend(page_cells.iter().map(|(number, i, title, selected)| Tab {
            window: -1 - (number * 32 + *i as isize),
            title: title.clone(),
            edited: false,
            selected: *selected,
            file: None,
        }));
        let marks = attention_marks(&marked);
        if *self.tabs_shown.borrow() == (marked.clone(), room, marks.clone()) {
            if let Some(scroll) = TabScroll::find(&self.tabs) {
                scroll.restore(strip_group, false);
            }
            return;
        }
        let resized = self.tabs_shown.borrow().1 != room;
        for view in self.tabs.subviews().to_vec() {
            view.removeFromSuperview();
        }
        let glyph = |name: &str, label: &str, points: f64| {
            if let Some(image) =
                crate::icons::glyph(name).and_then(|g| glyph_image(g, points, label))
            {
                return image;
            }
            let config =
                NSImageSymbolConfiguration::configurationWithPointSize_weight(points, unsafe {
                    NSFontWeightMedium
                });
            let image = symbol(name, label);
            image.imageWithSymbolConfiguration(&config).unwrap_or(image)
        };
        let item = |title: &str, action: objc2::runtime::Sel, tag: isize| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(""),
                )
            };
            unsafe { item.setTarget(Some(target)) };
            item.setTag(tag);
            item
        };
        // A cell that is not a tab stands in a holder: the strip's own
        // children are its tabs only (the order a drag reads).
        let square = NSSize::new(height, height);
        let holder = |x: f64, width: f64| {
            let view = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(x, 0.), NSSize::new(width, height)),
            );
            self.tabs.addSubview(&view);
            view
        };
        // Home, the strip's first cell: a quiet glyph.
        if !home_hidden {
            holder(0., home_width).addSubview(&self._delegate.ivars().home);
        }
        // A title in one size and weight whatever its state, so a tab is as
        // wide showing as not. A label keeps `LABEL_PAD` clear inside each
        // end of its frame.
        const LABEL_PAD: f64 = 2.;
        let lead = |tab: &Tab| {
            TAB_PAD
                + if tab.edited || needs_attention(tab.window) {
                    TAB_DOT + TAB_DOT_GAP
                } else {
                    0.
                }
                + TAB_KIND
                + TAB_KIND_GAP
        };
        let kind_glyph = |kind: TabKind, x: f64| {
            let image = glyph(kind.symbol(), "", TAB_KIND - 1.);
            let view = NSImageView::imageViewWithImage(&image, mtm);
            view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            view.setFrame(NSRect::new(
                NSPoint::new(x, ((height - TAB_KIND) / 2.).floor()),
                NSSize::new(TAB_KIND, TAB_KIND),
            ));
            view.setAccessibilityElement(false);
            view
        };
        let labels: Vec<(Retained<NSTextField>, NSSize)> = tabs
            .iter()
            .map(|tab| {
                let (shown, cut_end) = tab_label(tab, &tabs);
                let label = NSTextField::labelWithString(&NSString::from_str(&shown), mtm);
                label.setFont(Some(&NSFont::systemFontOfSize_weight(
                    t.typography.title as f64,
                    unsafe { NSFontWeightRegular },
                )));
                // Cut in the middle, so a name's start and end both stay;
                // where that would read like another tab's name, the name
                // from where they part, cut at its end (`distinct_title`).
                label.setLineBreakMode(if cut_end {
                    NSLineBreakMode::ByTruncatingTail
                } else {
                    NSLineBreakMode::ByTruncatingMiddle
                });
                label.setAccessibilityElement(false);
                let natural = label.fittingSize();
                (label, natural)
            })
            .collect();
        let widths: Vec<f64> = tabs
            .iter()
            .zip(&labels)
            .map(|(tab, (_, size))| {
                (lead(tab) + size.width - 2. * LABEL_PAD + TAB_PAD)
                    .ceil()
                    .min(TAB_MAX)
            })
            .collect();
        let page_id = |number: isize, index: usize| -> Option<String> {
            if number == own {
                self.pages.borrow().0.get(index).map(|(id, _)| id.clone())
            } else {
                others
                    .iter()
                    .find(|(n, _)| *n == number)
                    .and_then(|(_, pages)| pages.get(index))
                    .map(|(id, _)| id.clone())
            }
        };
        let pages: Vec<_> = page_cells
            .iter()
            .map(|(number, index, title, selected)| {
                let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
                label.setFont(Some(&NSFont::systemFontOfSize_weight(
                    t.typography.title as f64,
                    unsafe { NSFontWeightRegular },
                )));
                label.setAccessibilityElement(false);
                let size = label.fittingSize();
                let board = page_id(*number, *index).is_some_and(|id| id.starts_with(STORYBOARD_PAGE));
                let kind = if board { TAB_KIND + TAB_KIND_GAP } else { 0. };
                let width =
                    (TAB_PAD + kind + size.width - 2. * LABEL_PAD + TAB_PAD + TAB_CLOSE).ceil();
                (*number, *index, title, *selected, label, size, width, board)
            })
            .collect();
        let layout = TabLayout::new(
            widths
                .iter()
                .copied()
                .chain(pages.iter().map(|page| page.6)),
            room,
            height,
        );
        let document = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(layout.document, height)),
        );
        let mut active = None;
        let mut x = 0.;
        for ((tab, (label, size)), width) in tabs.iter().zip(&labels).zip(widths) {
            let title = NSString::from_str(&tab.title);
            let button: Retained<TabButton> = unsafe {
                msg_send![
                    TabButton::class(),
                    buttonWithTitle: objc2_foundation::ns_string!(""),
                    target: &**target,
                    action: sel!(selectTab:)
                ]
            };
            // The button is the whole cell and draws nothing (no title of
            // its own, only a name for VoiceOver): the cell draws the fill,
            // the label the title.
            button.setFocusRingType(NSFocusRingType::None);
            button.setTransparent(true);
            button.setAccessibilityLabel(Some(&title));
            button.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
            button.setTag(tab.window);
            button.setToolTip(Some(&NSString::from_str(&tab_tooltip(tab))));
            button.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tab")));
            button.setAccessibilitySelected(tab.selected);
            // Right-click: the tab's own menu. Where the project is first
            // (v1's tab and title said it): Finder for a file, Home for the
            // library; its path; Rename; then reorder, detach, close.
            let menu = NSMenu::new(mtm);
            for (label, action) in tab_place_items(tab.file.is_some()) {
                menu.addItem(&item(label, action, tab.window));
            }
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            menu.addItem(&item("Close Tab", sel!(closeTab:), tab.window));
            menu.addItem(&item("Close Other Tabs", sel!(closeOtherTabs:), tab.window));
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            menu.addItem(&item("Move Tab Left", sel!(moveTabLeft:), tab.window));
            menu.addItem(&item("Move Tab Right", sel!(moveTabRight:), tab.window));
            menu.addItem(&item(
                "Move Tab to New Window",
                sel!(moveTabOut:),
                tab.window,
            ));
            unsafe { button.setMenu(Some(&menu)) };
            // The title starts on the tab's inset (after the edited dot)
            // and is cut in the middle when the tab is narrower than it, so
            // the start and the end of a name both stay.
            let from = lead(tab) - LABEL_PAD;
            label.setFrame(NSRect::new(
                NSPoint::new(from, ((height - size.height) / 2.).floor()),
                NSSize::new(
                    (width - from - TAB_PAD + LABEL_PAD).min(size.width),
                    size.height,
                ),
            ));
            // Its end fades out under the close button: a mask, so the
            // title never moves.
            let fade = CAGradientLayer::new();
            let (ink, clear) = (
                mask_stop(&NSColor::blackColor()),
                mask_stop(&NSColor::clearColor()),
            );
            unsafe {
                fade.setColors(Some(&NSArray::from_retained_slice(&[
                    ink.clone(),
                    ink,
                    clear.clone(),
                    clear,
                ])));
            }
            fade.setStartPoint(NSPoint::new(0., 0.5));
            fade.setEndPoint(NSPoint::new(1., 0.5));
            fade.setFrame(NSRect::new(NSPoint::ZERO, label.frame().size));
            label.setWantsLayer(true);
            if let Some(layer) = label.layer() {
                unsafe { layer.setMask(Some(&fade)) };
            }
            let close = unsafe {
                NSButton::buttonWithImage_target_action(
                    &glyph("xmark", "Close Project", 8.5),
                    Some(target),
                    Some(sel!(closeTab:)),
                    mtm,
                )
            };
            close.setFocusRingType(NSFocusRingType::None);
            close.setBordered(false);
            close.setTag(tab.window);
            close.setToolTip(Some(&NSString::from_str("Close Project")));
            close.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tab.close")));
            close.setFrame(NSRect::new(
                NSPoint::new(width - TAB_CLOSE_PAD - TAB_CLOSE, (height - TAB_CLOSE) / 2.),
                NSSize::new(TAB_CLOSE, TAB_CLOSE),
            ));
            let view = TabView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 0.), NSSize::new(width, height)),
                Retained::into_super(Retained::into_super(label.clone())),
                Some(close.clone()),
                Some(fade),
                tab.edited,
                tab.selected,
                needs_attention(tab.window),
            );
            let tab_style = resolve_tab_style(t, &self.control_styles);
            if tab_style.wants_flat_native_replacement() {
                view.set_control_style(Some(tab_style));
            }
            view.addSubview(label);
            view.set_kind(kind_glyph(TabKind::Project, lead(tab) - TAB_KIND - TAB_KIND_GAP));
            button.setAccessibilityRoleDescription(Some(&NSString::from_str(TabKind::Project.role())));
            view.addSubview(&button);
            view.addSubview(&close);
            document.addSubview(&view);
            if tab.selected {
                active = Some((tab.window, view.frame()));
            }
            view.reveal(false);
            view.restyle();
            x += width + TAB_GAP;
        }
        // The open pages after the projects: a cell each, as a tab (its
        // title, its close button), in a holder of its own so a drag along
        // the strip reads the project tabs only. A storyboard's has its menu.
        for (number, index, title, selected, label, size, width, board) in pages {
            let name = NSString::from_str(title);
            let button: Retained<TabButton> = unsafe {
                msg_send![
                    TabButton::class(),
                    buttonWithTitle: objc2_foundation::ns_string!(""),
                    target: &**target,
                    action: sel!(selectPage:)
                ]
            };
            button.setFocusRingType(NSFocusRingType::None);
            button.setTransparent(true);
            button.setAccessibilityLabel(Some(&name));
            button.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
            button.setTag(page_tag(number, index, number == own));
            button.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.page")));
            button.setAccessibilitySelected(selected);
            if board {
                let menu = storyboard_page_menu(page_tag(number, index, number == own), target, mtm);
                unsafe { button.setMenu(Some(&menu)) };
                button.setAccessibilityRoleDescription(Some(&NSString::from_str(
                    TabKind::Storyboard.role(),
                )));
            }
            let kind = if board { TAB_KIND + TAB_KIND_GAP } else { 0. };
            label.setFrame(NSRect::new(
                NSPoint::new(TAB_PAD + kind - LABEL_PAD, ((height - size.height) / 2.).floor()),
                size,
            ));
            let close = unsafe {
                NSButton::buttonWithImage_target_action(
                    &glyph("xmark", &format!("Close {title}"), 8.5),
                    Some(target),
                    Some(sel!(closePage:)),
                    mtm,
                )
            };
            close.setFocusRingType(NSFocusRingType::None);
            close.setBordered(false);
            close.setTag(page_tag(number, index, number == own));
            close.setToolTip(Some(&NSString::from_str(&format!("Close {title}"))));
            close.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.page.close")));
            close.setFrame(NSRect::new(
                NSPoint::new(width - TAB_CLOSE_PAD - TAB_CLOSE, (height - TAB_CLOSE) / 2.),
                NSSize::new(TAB_CLOSE, TAB_CLOSE),
            ));
            let view = TabView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 0.), NSSize::new(width, height)),
                Retained::into_super(Retained::into_super(label.clone())),
                Some(close.clone()),
                None,
                false,
                selected,
                false,
            );
            let tab_style = resolve_tab_style(t, &self.control_styles);
            if tab_style.wants_flat_native_replacement() {
                view.set_control_style(Some(tab_style));
            }
            view.addSubview(&label);
            if board {
                view.set_kind(kind_glyph(TabKind::Storyboard, TAB_PAD));
            }
            view.addSubview(&button);
            view.addSubview(&close);
            let page = NSView::initWithFrame(NSView::alloc(mtm), view.frame());
            view.setFrameOrigin(NSPoint::ZERO);
            page.addSubview(&view);
            document.addSubview(&page);
            if selected {
                active = Some((-1 - (number * 32 + index as isize), page.frame()));
            }
            view.reveal(false);
            view.restyle();
            x += width + TAB_GAP;
        }
        let mut x = home_width + TAB_GAP;
        if layout.viewport > 0. {
            let frame = NSRect::new(NSPoint::new(x, 0.), NSSize::new(layout.viewport, height));
            let scroll = TabScroll::new(mtm, frame, layout, &document, active);
            self.tabs.addSubview(&scroll);
            scroll.restore(strip_group, resized);
            x += layout.viewport + TAB_GAP;
        }
        // The strip's own buttons after the last tab: every project (once
        // they no longer fit), then a new one. Each is a quiet glyph in a
        // cell of its own, so the pointer finds the strip's fill under it.
        let tool = |button: &NSButton, x: f64| {
            button.setFocusRingType(NSFocusRingType::None);
            button.setFrame(NSRect::new(NSPoint::ZERO, square));
            let cell = TabView::new(
                mtm,
                NSRect::new(NSPoint::ZERO, square),
                Retained::into_super(Retained::into_super(objc2::Message::retain(button))),
                None,
                None,
                false,
                false,
                false,
            );
            cell.addSubview(button);
            cell.restyle();
            holder(x, height).addSubview(&cell);
        };
        if layout.menu {
            let more = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                NSRect::new(NSPoint::ZERO, square),
                true,
            );
            more.setBordered(false);
            more.addItemWithTitle(&NSString::from_str(""));
            // The glyph stands in the middle of the target, in place of the
            // pull-down's own arrow at its edge.
            if let Some(cell) = more
                .cell()
                .and_then(|c| c.downcast::<NSPopUpButtonCell>().ok())
            {
                cell.setArrowPosition(NSPopUpArrowPosition::NoArrow);
            }
            if let Some(face) = more.itemAtIndex(0) {
                face.setImage(Some(&glyph("chevron.down", "All Projects", 10.)));
            }
            more.setImagePosition(NSCellImagePosition::ImageOnly);
            if let Some(menu) = more.menu() {
                for tab in &tabs {
                    // Named as the strip names them: alike titles told apart.
                    let row = item(&tab_label(tab, &tabs).0, sel!(selectTab:), tab.window);
                    row.setState(if tab.selected {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                    menu.addItem(&row);
                }
            }
            more.setToolTip(Some(&NSString::from_str("All Projects")));
            more.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.tabs.all")));
            tool(&more, x);
            x += height + TAB_GAP;
        }
        let add = unsafe {
            NSButton::buttonWithImage_target_action(
                &glyph("plus", "New Project", 12.),
                Some(target),
                Some(sel!(newTab:)),
                mtm,
            )
        };
        add.setBordered(false);
        add.setButtonType(NSButtonType::MomentaryChange);
        add.setToolTip(Some(&NSString::from_str("New Project")));
        add.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.newProject")));
        tool(&add, x);
        self.tabs_width.setConstant(x + height);
        *self.tabs_shown.borrow_mut() = (marked, room, marks);
    }
    /// The bar's leading strip: Home, then the name of what the window shows
    /// (Separate windows: one project per window): the project with its menu and its
    /// state under it, or a page's name. Rebuilt only when the name, the
    /// state, Recent or the room beside the tools change.
    fn sync_project_bar(&self) {
        let own = self.window.windowNumber();
        let group = tab_windows(&self.window);
        if group.len() > 1 {
            hide_system_tab_bar(&self.window);
        }
        let selected = unsafe {
            let tab_group: *mut AnyObject = msg_send![&*self.window, tabGroup];
            let window: *mut NSWindow = if tab_group.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![tab_group, selectedWindow]
            };
            window.as_ref().map_or(own, |w| w.windowNumber())
        };
        let tabs: Vec<Tab> = group
            .iter()
            .map(|w| Tab {
                window: w.windowNumber(),
                title: w.title().to_string(),
                edited: w.isDocumentEdited(),
                // On Home or a page the lit item is that: no project tab is.
                selected: !self.aside() && (group.len() == 1 || w.windowNumber() == selected),
                file: w
                    .representedURL()
                    .and_then(|url| url.path())
                    .map(|path| path.to_string()),
            })
            .collect();
        let (mtm, t, target) = (self.window.mtm(), &self.tokens, &self._target);
        let height = t.metrics.control as f64;
        let title_cfg = self.title_override.borrow().clone();
        let home_hidden = title_cfg.home.as_ref().and_then(|h| h.visible) == Some(false);
        let home_width = if home_hidden {
            -TAB_GAP
        } else {
            self._delegate.ivars().home.frame().size.width
        };
        // The tools stay in the middle of the bar however many projects are
        // open: the tabs have what lies between the strip's leading edge and
        // the tools, less Home and New Project.
        let leading = self
            .tabs
            .convertRect_toView(self.tabs.bounds(), None)
            .origin
            .x;
        let tools_item = self
            ._toolbar
            .items()
            .to_vec()
            .into_iter()
            .find(|item| item.itemIdentifier().to_string() == "tools");
        // Home or a page hides the tools but keeps their place: the strip
        // keeps its width as the window moves between a project and a page.
        let tools_placed =
            self.aside() || tools_item.as_ref().is_some_and(|item| !item.isHidden());
        let tools_centered = self
            ._toolbar
            .centeredItemIdentifiers()
            .containsObject(&NSString::from_str("tools"));
        let tools = if tools_placed && tools_centered {
            tools_item
                .and_then(|item| item.view())
                .map_or(0., |view| view.frame().size.width)
        } else {
            0.
        };
        let win_w = self.window.frame().size.width;
        let room = if self.tabs_float.get() {
            (TabLayout::floating_room(win_w, height) - (home_width - height)).max(TAB_MIN)
        } else if tools_placed
            && tools_centered
            && leading < win_w / 2. - (tools.max(TAB_TOOLS) / 2. + TAB_CLEAR)
        {
            (win_w / 2.
                - (tools.max(TAB_TOOLS) / 2. + TAB_CLEAR)
                - leading.max(TAB_LEADING)
                - height
                - home_width
                - 2. * TAB_GAP)
                .max(TAB_MIN)
                .floor()
        } else {
            (win_w * 0.28).clamp(TAB_MIN, TAB_MAX).floor()
        };
        let pages = self.pages.borrow().clone();
        // One project per window, no tabs (owner decision, 2026-11-14): the
        // bar names what the window shows. The project, with its state
        // (“Edited”, “Saving…”) under it and one menu for every project job;
        // a page (Settings, the Store) by its own name; nothing on Home,
        // whose button is lit.
        let page = pages.1.and_then(|i| pages.0.get(i)).cloned();
        // A storyboard's name has a menu of its own (`storyboard_menu_entries`).
        let storyboard = page
            .as_ref()
            .map(|(id, _)| id.clone())
            .filter(|id| id.starts_with(STORYBOARD_PAGE));
        let project = tabs
            .iter()
            .find(|t| t.window == own)
            .map(|t| t.title.clone());
        let project_cfg = title_cfg.project_title.clone().unwrap_or_default();
        let state = if project_cfg.show_subtitle == Some(false) {
            String::new()
        } else {
            self.window.subtitle().to_string()
        };
        let project = project.filter(|_| project_cfg.visible != Some(false));
        let title: Option<(String, String, bool)> = match (page, project) {
            (Some((_, page)), _) => Some((page, String::new(), storyboard.is_some())),
            (None, Some(name)) if !self.home.get() => Some((name, state, true)),
            _ => None,
        };
        let recent: Vec<(String, String)> = self
            .menu_state
            .borrow()
            .as_ref()
            .map(|s| s.recent.clone())
            .unwrap_or_default();
        // The strip redraws when what it names, its state or Recent change.
        let mut marked: Vec<Tab> = title
            .iter()
            .map(|(name, sub, menu)| Tab {
                window: 0,
                title: format!("{name}\n{sub}"),
                edited: !sub.is_empty(),
                selected: *menu,
                file: storyboard.clone(),
            })
            .collect();
        marked.extend(recent.iter().enumerate().map(|(i, (id, name))| Tab {
            window: -1 - i as isize,
            title: format!("{id}\n{name}"),
            edited: false,
            selected: false,
            file: None,
        }));
        let marks = attention_marks(&marked);
        if *self.tabs_shown.borrow() == (marked.clone(), room, marks.clone()) {
            return;
        }
        for view in self.tabs.subviews().to_vec() {
            view.removeFromSuperview();
        }
        let glyph = |name: &str, label: &str, points: f64| {
            if let Some(image) =
                crate::icons::glyph(name).and_then(|g| glyph_image(g, points, label))
            {
                return image;
            }
            let config =
                NSImageSymbolConfiguration::configurationWithPointSize_weight(points, unsafe {
                    NSFontWeightMedium
                });
            let image = symbol(name, label);
            image.imageWithSymbolConfiguration(&config).unwrap_or(image)
        };
        let holder = |x: f64, width: f64| {
            let view = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(x, 0.), NSSize::new(width, height)),
            );
            self.tabs.addSubview(&view);
            view
        };
        // Home, the strip's first cell: a quiet glyph.
        if !home_hidden {
            holder(0., home_width).addSubview(&self._delegate.ivars().home);
        }
        let mut x = home_width + TAB_GAP;
        if let Some((name, sub, menu)) = title {
            let agent = name.starts_with("● ");
            let name = name.strip_prefix("● ").unwrap_or(&name).to_owned();
            let dot_room = if agent { 10. } else { 0. };
            // A label keeps `LABEL_PAD` clear inside each end of its frame.
            const LABEL_PAD: f64 = 2.;
            const CHEVRON: f64 = 9.;
            let name_label = NSTextField::labelWithString(&NSString::from_str(&name), mtm);
            name_label.setFont(Some(&NSFont::systemFontOfSize_weight(
                t.typography.title as f64,
                unsafe { NSFontWeightSemibold },
            )));
            name_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name_label.setAccessibilityElement(false);
            let name_size = name_label.fittingSize();
            // Unsaved is said calmly: “Edited” in the secondary ink (and the
            // dot AppKit puts in the close button), never a warning colour.
            let sub_label = (!sub.is_empty()).then(|| {
                let label = NSTextField::labelWithString(&NSString::from_str(&sub), mtm);
                label.setFont(Some(&NSFont::systemFontOfSize_weight(
                    t.typography.minimum as f64,
                    unsafe { NSFontWeightRegular },
                )));
                label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                label.setAccessibilityElement(false);
                label
            });
            let sub_size = sub_label
                .as_ref()
                .map_or(NSSize::new(0., 0.), |l| l.fittingSize());
            let show_chevron =
                menu && (storyboard.is_some() || project_cfg.show_chevron != Some(false));
            let chevron_room = if show_chevron { CHEVRON + TAB_DOT_GAP } else { 0. };
            let text = name_size.width.max(sub_size.width) - 2. * LABEL_PAD + dot_room;
            // The name truncates before it would reach the tools.
            let width = (TAB_PAD + text + chevron_room + TAB_PAD)
                .ceil()
                .min(room.max(TAB_MIN));
            let text_room =
                (width - 2. * TAB_PAD - chevron_room + 2. * LABEL_PAD - dot_room).max(0.);
            // One line centred; two lines (name, state) share the height.
            let lines = name_size.height + sub_size.height;
            let top = ((height - lines) / 2.).floor();
            let flipped = self.tabs.isFlipped();
            let at = |y_from_top: f64, h: f64| {
                if flipped {
                    y_from_top
                } else {
                    height - y_from_top - h
                }
            };
            name_label.setFrame(NSRect::new(
                NSPoint::new(TAB_PAD - LABEL_PAD + dot_room, at(top, name_size.height)),
                NSSize::new(text_room.min(name_size.width), name_size.height),
            ));
            let cell = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(width, height)),
            );
            let title_style = resolve_tab_style(t, &self.control_styles);
            if title_style.wants_flat_native_replacement() {
                cell.setWantsLayer(true);
                if let Some(layer) = cell.layer() {
                    layer.setCornerRadius(f64::from(title_style.radius));
                    if title_style.material != ControlMaterial::Transparent
                        && let Some(rgb) = title_style.fill
                    {
                        layer.setBackgroundColor(Some(&native_color(rgb).CGColor()));
                    }
                    if title_style.border_width > 0.0
                        && let Some(b) = title_style.border_color
                    {
                        layer.setBorderWidth(f64::from(title_style.border_width));
                        layer.setBorderColor(Some(&native_color(b).CGColor()));
                    }
                }
                if let Some(rgb) = title_style.text_color {
                    name_label.setTextColor(Some(&native_color(rgb)));
                }
                if let Some(label) = &sub_label
                    && let Some(rgb) = title_style.muted_text_color
                {
                    label.setTextColor(Some(&native_color(rgb)));
                }
            }
            cell.addSubview(&name_label);
            if agent {
                let dot = NSImageView::imageViewWithImage(&title_agent_dot(t), mtm);
                dot.setFrame(NSRect::new(
                    NSPoint::new(TAB_PAD - 2., at(top + (name_size.height - 8.) / 2., 8.)),
                    NSSize::new(8., 8.),
                ));
                dot.setAccessibilityLabel(Some(&NSString::from_str("Agent running")));
                cell.addSubview(&dot);
            }
            if let Some(label) = &sub_label {
                label.setFrame(NSRect::new(
                    NSPoint::new(
                        TAB_PAD - LABEL_PAD + dot_room,
                        at(top + name_size.height, sub_size.height),
                    ),
                    NSSize::new(text_room.min(sub_size.width), sub_size.height),
                ));
                cell.addSubview(label);
            }
            let spoken = if sub.is_empty() {
                name.clone()
            } else {
                format!("{name}, {sub}")
            };
            if menu {
                if show_chevron {
                    let chevron = NSImageView::imageViewWithImage(
                        &glyph(
                            "chevron.down",
                            if storyboard.is_some() {
                                "Storyboard Menu"
                            } else {
                                "Project Menu"
                            },
                            CHEVRON,
                        ),
                        mtm,
                    );
                    chevron.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                    chevron.setFrame(NSRect::new(
                        NSPoint::new(width - TAB_PAD - CHEVRON, ((height - CHEVRON) / 2.).floor()),
                        NSSize::new(CHEVRON, CHEVRON),
                    ));
                    cell.addSubview(&chevron);
                }
                // The whole name is the button; it draws nothing itself.
                let button = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str(""),
                        Some(target),
                        Some(sel!(projectMenu:)),
                        mtm,
                    )
                };
                button.setTransparent(true);
                button.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
                button.setToolTip(Some(&NSString::from_str(&name)));
                button.setAccessibilityLabel(Some(&NSString::from_str(&spoken)));
                button.setAccessibilityIdentifier(Some(&NSString::from_str(
                    if storyboard.is_some() {
                        STORYBOARD_TITLE
                    } else {
                        "shell.toolbar.project"
                    },
                )));
                let entries = if storyboard.is_some() {
                    storyboard_menu_entries()
                } else {
                    project_menu_entries_with(&name, &recent, title_cfg.project_menu.as_deref())
                };
                let items = NSMenu::new(mtm);
                items.setAutoenablesItems(false);
                items.setAppearance(Some(&self.window.effectiveAppearance()));
                append_menu(&items, &entries, target, mtm);
                for item in items.itemArray().to_vec() {
                    let command = item
                        .representedObject()
                        .and_then(|o| o.downcast::<NSString>().ok())
                        .map(|c| c.to_string());
                    if let Some(chord) = command.as_deref().and_then(project_menu_chord) {
                        let (key, flags) = menu::accelerator(chord);
                        item.setKeyEquivalent(&NSString::from_str(&key));
                        item.setKeyEquivalentModifierMask(NSEventModifierFlags(flags as _));
                    }
                }
                unsafe { button.setMenu(Some(&items)) };
                cell.addSubview(&button);
            } else {
                cell.setAccessibilityElement(true);
                cell.setAccessibilityLabel(Some(&NSString::from_str(&spoken)));
            }
            holder(x, width).addSubview(&cell);
            x += width + TAB_GAP;
        }
        self.tabs_width.setConstant(x);
        *self.tabs_shown.borrow_mut() = (marked, room, marks);
        if self.is_fullscreen() {
            style_fullscreen_toolbar(&self.window, &self.tabs, &self.tokens, true);
        }
    }
    /// Home or a page shows over the project.
    fn aside(&self) -> bool {
        self.home.get() || self.pages.borrow().1.is_some()
    }
    /// A storyboard's page is the one showing: its name has its own menu
    /// and Create Project takes Export's place.
    fn storyboard_shown(&self) -> bool {
        self.shown_page()
            .is_some_and(|id| id.starts_with(STORYBOARD_PAGE))
    }
    /// Export's place holds the window's main job: Export for a project,
    /// Create Project while a storyboard shows (`create_project_look`), in
    /// the same prominent accent button.
    fn sync_export_slot(&self, item: &NSToolbarItem) {
        let creates = self.storyboard_shown();
        if creates == (item.action() == Some(sel!(createProject:))) {
            return;
        }
        if !creates {
            unsafe { item.setAction(Some(sel!(act:))) };
        }
        self.apply_toolbar_appearance(item);
        if !creates && let Some(activity) = self.export_activity {
            if let Some(base) = self._delegate.ivars().baselines.borrow().get("export") {
                item.setLabel(&base.label);
            }
            item.setTitle(&NSString::from_str(&activity.title()));
            item.setToolTip(Some(&NSString::from_str(&activity.tooltip())));
            item.setImage(Some(&export_progress_image(activity.percent)));
        }
    }
    /// Rename… in a storyboard's menu: its name in the bar becomes a field
    /// holding the name, all of it selected, as a document's title does in
    /// its title bar. Return or a click elsewhere names the storyboard and
    /// Escape keeps the name it had (`renameTitle:`); the app then ends it
    /// (`end_title_rename`). In Tabs mode the storyboard's lit cell in the
    /// strip holds the field, at the cell's width.
    pub fn rename_title(&self) {
        let identifier = |view: &NSView| -> Option<String> {
            let id: Option<Retained<NSString>> = unsafe { msg_send![view, accessibilityIdentifier] };
            id.map(|id| id.to_string())
        };
        let strip = crate::tabs_mode();
        let Some(button) = descendant(&self.tabs, &|view| {
            if strip {
                let lit: bool = unsafe { msg_send![view, isAccessibilitySelected] };
                lit && identifier(view).as_deref() == Some("shell.toolbar.page")
            } else {
                identifier(view).as_deref() == Some(STORYBOARD_TITLE)
            }
        }) else {
            return;
        };
        let Some(cell) = (unsafe { button.superview() }) else {
            return;
        };
        let (mtm, t) = (self.window.mtm(), &self.tokens);
        let name = button
            .toolTip()
            .or_else(|| unsafe { msg_send![&*button, title] })
            .map(|n: Retained<NSString>| n.to_string())
            .unwrap_or_default();
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), NSRect::ZERO);
        field.setStringValue(&NSString::from_str(&name));
        field.setPlaceholderString(Some(&NSString::from_str(&name)));
        field.setFont(Some(&NSFont::systemFontOfSize_weight(
            t.typography.title as f64,
            if strip {
                unsafe { NSFontWeightRegular }
            } else {
                unsafe { NSFontWeightSemibold }
            },
        )));
        field.setEditable(true);
        field.setSelectable(true);
        field.setBezeled(true);
        field.setBezelStyle(NSTextFieldBezelStyle::RoundedBezel);
        if let Some(text) = field.cell() {
            text.setScrollable(true);
            text.setWraps(false);
            text.setUsesSingleLineMode(true);
            text.setSendsActionOnEndEditing(true);
        }
        field.setAccessibilityLabel(Some(&NSString::from_str("Storyboard Name")));
        field.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.storyboardName")));
        unsafe {
            field.setTarget(Some(&self._target));
            field.setAction(Some(sel!(renameTitle:)));
            let _: () = msg_send![&*field, setDelegate: &*self._target];
        }
        let height = t.metrics.control as f64;
        let fit = field.fittingSize();
        let field_height = fit.height.min(height);
        for view in cell.subviews().to_vec() {
            view.setHidden(true);
        }
        if strip {
            const LABEL_PAD: f64 = 2.;
            let inset = TAB_PAD - LABEL_PAD;
            let size = cell.frame().size;
            field.setFrame(NSRect::new(
                NSPoint::new(inset, ((size.height - field_height) / 2.).floor()),
                NSSize::new(size.width - 2. * inset, field_height),
            ));
        } else {
            // As wide as the name wants, within the room the strip has.
            let room = self.tabs_shown.borrow().1.max(RENAME_MIN);
            let width = (fit.width + 2. * TAB_PAD).clamp(RENAME_MIN, room).ceil();
            field.setFrame(NSRect::new(
                NSPoint::new(0., ((height - field_height) / 2.).floor()),
                NSSize::new(width, field_height),
            ));
            cell.setFrameSize(NSSize::new(width, height));
            if let Some(holder) = unsafe { cell.superview() } {
                holder.setFrameSize(NSSize::new(width, height));
                self.tabs_width
                    .setConstant(holder.frame().origin.x + width + TAB_GAP);
            }
        }
        cell.addSubview(&field);
        self.window.makeFirstResponder(Some(&field));
    }
    /// The name field's work is done: the bar names the storyboard again
    /// (by its new name once its page has it) and the canvas has the
    /// keyboard back.
    pub fn end_title_rename(&self) {
        self.tabs_shown.borrow_mut().1 = -1.0;
        self.sync_tabs();
        let gpui: &NSResponder = &self.gpui;
        self.window.makeFirstResponder(Some(gpui));
    }
    /// The pages open in the strip (id and title) and the one showing over
    /// the project: its cell is lit, Home's is not, and the document's own
    /// controls step aside as on Home.
    pub fn set_pages(&self, pages: Vec<(String, String)>, shown: Option<usize>) {
        let next = (pages, shown);
        if *self.pages.borrow() == next {
            return;
        }
        let own = self.window.windowNumber();
        PAGES.with(|p| p.borrow_mut().insert(own, next.0.clone()));
        *self.pages.borrow_mut() = next;
        // The session records which pages are open (a relaunch opens them).
        route(own, "persistSession".into());
        self.restyle_aside();
        // The other tabs of the group show this window's pages too.
        for other in tab_windows(&self.window) {
            if other.windowNumber() != own {
                route(other.windowNumber(), "syncTabs".into());
            }
        }
    }
    /// Which page shows (`None`: the project or Home).
    pub fn shown_page(&self) -> Option<String> {
        let pages = self.pages.borrow();
        pages
            .1
            .and_then(|i| pages.0.get(i))
            .map(|(id, _)| id.clone())
    }
    /// Home over the window: the Home item reads selected, and the
    /// document's own controls (tools, sidebars, Export, the title) step
    /// aside, as v1's titlebar hides Export and the panel library on Home.
    pub fn set_home(&self, home: bool) {
        if self.home.get() == home {
            self._delegate
                .ivars()
                .home
                .select(home && self.pages.borrow().1.is_none());
            return;
        }
        self.home.set(home);
        self.restyle_aside();
    }
    /// While a storyboard shows, its board runs under the bar and the strip
    /// floats in the bar's middle as one Liquid Glass group (the system's,
    /// as a bordered item has it), the way the board's own controls float
    /// at its foot. Anywhere else the strip sits straight on the bar.
    fn sync_floating_tabs(&self) {
        let float = self.storyboard_shown();
        if self.tabs_float.replace(float) == float {
            return;
        }
        if let Some(item) = self
            ._toolbar
            .items()
            .to_vec()
            .into_iter()
            .find(|item| item.itemIdentifier().to_string() == "title")
        {
            item.setBordered(float);
        }
        self.sync_toolbar_centering();
        // Laid out again in its new room.
        self.tabs_shown.borrow_mut().1 = -1.0;
    }
    fn restyle_aside(&self) {
        let aside = self.aside();
        self._delegate
            .ivars()
            .home
            .select(self.home.get() && self.pages.borrow().1.is_none());
        // A page's sidebar is as wide as its own.
        if let Some(view) = self.sidebar.borrow_mut().take() {
            view.removeFromSuperview();
        }
        self.sync_sidebar();
        self.sync_floating_tabs();
        self.sync_tabs();
        for item in self._toolbar.items().to_vec() {
            let name = item.itemIdentifier().to_string();
            // The tabs stay, as in v1's title bar on Home.
            if matches!(name.as_str(), "tools" | "add" | "export") {
                let class = match name.as_str() {
                    "tools" => "segmented",
                    "add" => "menuButton",
                    _ => "button",
                };
                let style_hidden = self
                    .control_styles
                    .resolve(&self.tokens, class, "toolbar", &format!("toolbar.{name}"))
                    .hidden;
                // A storyboard's Create Project takes Export's place.
                let creates = name == "export" && self.storyboard_shown();
                item.setHidden(
                    (aside && !creates)
                        || style_hidden
                        || toolbar_hidden(&self._delegate.ivars().mods.borrow(), &name),
                );
                if name == "export" {
                    self.sync_export_slot(&item);
                }
            }
        }
        self.sync_panel_library();
        self.sync_agent_button();
    }
    /// Panels leaves the toolbar while Home or a page shows (or an extension
    /// hides it) and comes back before Settings with the editor. It shares
    /// one Liquid Glass group with Settings, and a hidden member can still
    /// size that group (reported on 2.0.5: Settings off-centre in a wider
    /// pill on Home). The item is the delegate's cached one, so it returns
    /// as it left.
    fn sync_panel_library(&self) {
        let toolbar = &self._toolbar;
        let style_hidden = self
            .control_styles
            .resolve(&self.tokens, "button", "toolbar", "toolbar.panelLibrary")
            .hidden;
        let shown = self.declared_toolbar_order().iter().any(|id| id == "panelLibrary")
            && !self.aside()
            && !style_hidden
            && !toolbar_hidden(&self._delegate.ivars().mods.borrow(), "panelLibrary");
        let items = toolbar.items();
        let index_of = |name: &str| {
            items
                .iter()
                .position(|item| item.itemIdentifier().to_string() == name)
        };
        match (shown, index_of("panelLibrary")) {
            (false, Some(index)) => toolbar.removeItemAtIndex(index as isize),
            (true, None) => {
                if self.control_styles.is_empty()
                    && let Some(stock_item) = self
                        ._delegate
                        .ivars()
                        .stock_menu_items
                        .borrow()
                        .get("panelLibrary")
                        .cloned()
                {
                    self._delegate
                        .ivars()
                        .items
                        .borrow_mut()
                        .insert("panelLibrary".into(), stock_item);
                }
                let at = index_of("settings").unwrap_or(items.len());
                toolbar.insertItemWithItemIdentifier_atIndex(
                    objc2_foundation::ns_string!("panelLibrary"),
                    at as isize,
                );
                if let Some(item) = toolbar
                    .items()
                    .iter()
                    .find(|item| item.itemIdentifier().to_string() == "panelLibrary")
                {
                    item.setHidden(false);
                    item.setEnabled(true);
                    self.apply_toolbar_appearance(&item);
                    if !self.control_styles.is_empty() {
                        let selected_tool = self.selected_tool.borrow().clone();
                        let disabled_tools = self.disabled_tools.borrow().clone();
                        let timeline_tool = self.timeline_tool.borrow().clone();
                        let shape_variant = self.shape_variant.borrow().clone();
                        apply_toolbar_controls_on_delegate(
                            self._target.mtm(),
                            &self._toolbar,
                            &self._delegate,
                            &self._target,
                            &self.tokens,
                            &self.control_styles,
                            self.aside(),
                            &selected_tool,
                            &disabled_tools,
                            &timeline_tool,
                            &shape_variant,
                            self.export_activity,
                            self.shown_task_status.as_ref(),
                        );
                    }
                }
                self.order_extension_toolbar();
            }
            _ => {}
        }
    }
    /// The width of the sidebar column under Home or the page showing.
    pub fn sidebar_width(&self) -> f32 {
        if self.pages.borrow().1.is_some() {
            self.tokens.metrics.settings_sidebar
        } else {
            self.tokens.metrics.sidebar
        }
    }
    /// Home's sidebar column, which the GPUI view leaves unpainted, gets the
    /// chrome's ground (`sidebar_material`): one tone with the title bar and
    /// the ground around the sheet.
    fn sync_sidebar(&self) {
        let mut slot = self.sidebar.borrow_mut();
        if !self.aside() {
            if let Some(view) = slot.take() {
                view.removeFromSuperview();
            }
            return;
        }
        if slot.is_some() {
            return;
        }
        let view = sidebar_material(
            self.window.mtm(),
            &self.tokens,
            self.sidebar_width(),
            self.content.bounds().size.height,
            &self.control_styles,
        );
        self.content.addSubview_positioned_relativeTo(
            &view,
            NSWindowOrderingMode::Below,
            Some(&self.gpui),
        );
        *slot = Some(view);
    }
    /// Development builds: a tab action by index, through the same code the
    /// tab's buttons and menu run (`--open reviewTab:close:1`). `press` is
    /// a pointer press and release on the tab; `hover` the pointer over the
    /// strip's tab at that place, `hovertool` over New Project. `dragleft`
    /// and `dragright` carry the tab one place along the strip with pointer
    /// events posted to this app's own queue; `holdleft` and `holdright`
    /// keep it lifted for a few seconds first, for a capture.
    /// Development builds: resizes the window by (`dw`, `dh`) in twelve
    /// steps, two frames apart, its top-left corner kept, and writes
    /// `resize.txt` to `--save-dir`: for every hosted AppKit control, how far
    /// it stood, at the end of the run-loop turn that set a step's frame,
    /// from where the following frames put it. A line names a step AppKit
    /// displayed a turn later (the content and the controls then move
    /// together in that turn); what the screen showed is read from captures
    /// taken during the run.
    #[cfg(debug_assertions)]
    pub fn review_resize(&self, dw: f64, dh: f64) {
        use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
        use std::ffi::c_void;
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            static kCFRunLoopCommonModes: *const c_void;
            fn CFRunLoopGetMain() -> *mut c_void;
            fn CFRunLoopObserverCreateWithHandler(
                allocator: *const c_void,
                activities: usize,
                repeats: u8,
                order: isize,
                block: &block2::Block<dyn Fn(*mut c_void, usize)>,
            ) -> *mut c_void;
            fn CFRunLoopAddObserver(
                run_loop: *mut c_void,
                observer: *mut c_void,
                mode: *const c_void,
            );
            fn CFRelease(object: *mut c_void);
        }
        const BEFORE_WAITING: usize = 1 << 5;
        const STEPS: usize = 12;
        fn controls(view: &NSView, skip: &NSView, out: &mut Vec<(String, NSRect)>) {
            if std::ptr::eq(view, skip) || view.isHidden() {
                return;
            }
            if unsafe { msg_send![view, isKindOfClass: NSControl::class()] } {
                let name = format!(
                    "{} {:?}",
                    view.class().name().to_string_lossy(),
                    view.accessibilityLabel()
                        .map(|l| l.to_string())
                        .unwrap_or_default()
                );
                // From the window's top-left, which the resize keeps.
                let r = view.convertRect_toView(view.bounds(), None);
                let top = view.window().map_or(0., |w| w.frame().size.height);
                out.push((
                    name,
                    NSRect::new(
                        NSPoint::new(r.origin.x, top - r.origin.y - r.size.height),
                        r.size,
                    ),
                ));
                return;
            }
            for child in view.subviews().to_vec() {
                controls(&child, skip, out);
            }
        }
        let (window, gpui) = (self.window.clone(), self.gpui.clone());
        let read = move || {
            let mut out = vec![];
            if let Some(content) = window.contentView() {
                controls(&content, &gpui, &mut out);
            }
            out
        };
        let window = self.window.clone();
        let state = Rc::new(RefCell::new((0usize, read(), String::new(), 0f64)));
        let step = block2::RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let mut s = state.borrow_mut();
            let settled = read();
            if s.0 > 0 {
                // The same control in both readings (a list that changed
                // between them is not compared).
                for ((name, at), (same, now)) in s.1.clone().iter().zip(&settled) {
                    if name != same {
                        continue;
                    }
                    let off = (at.origin.x - now.origin.x)
                        .abs()
                        .max((at.origin.y - now.origin.y).abs())
                        .max((at.size.width - now.size.width).abs());
                    s.3 = s.3.max(off);
                    if off > 0.01 {
                        let line = format!("step {} {name}: {off:.1} pt behind\n", s.0);
                        s.2.push_str(&line);
                    }
                }
            }
            if s.0 == STEPS {
                unsafe { timer.as_ref().invalidate() };
                let report = format!(
                    "{} controls, {STEPS} steps of ({:.1}, {:.1}) pt, worst {:.1} pt\n{}",
                    settled.len(),
                    dw / STEPS as f64,
                    dh / STEPS as f64,
                    s.3,
                    s.2
                );
                if let Ok(dir) = std::env::var("PM_NATIVE_REVIEW_SAVE_DIR") {
                    let _ = std::fs::write(std::path::Path::new(&dir).join("resize.txt"), report);
                }
                return;
            }
            s.0 += 1;
            let mut frame = window.frame();
            frame.size.width += dw / STEPS as f64;
            frame.size.height += dh / STEPS as f64;
            frame.origin.y -= dh / STEPS as f64;
            drop(s);
            window.setFrame_display(frame, true);
            // Read once Core Animation has committed this turn of the run
            // loop (its observer runs at order 2,000,000): what the screen
            // gets together with the window's new size.
            let (state, read) = (state.clone(), read.clone());
            let committed = block2::RcBlock::new(move |_: *mut c_void, _: usize| {
                state.borrow_mut().1 = read();
            });
            unsafe {
                let observer = CFRunLoopObserverCreateWithHandler(
                    std::ptr::null(),
                    BEFORE_WAITING,
                    0,
                    2_000_001,
                    &committed,
                );
                CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
                CFRelease(observer);
            }
        });
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(1. / 30., true, &step) };
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
    }
    #[cfg(debug_assertions)]
    pub fn review_popup(&self, action: &str, value: &str) {
        for popup in [&self.palette, &self.fields] {
            let mut p = popup.borrow_mut();
            if !p.model.open {
                continue;
            }
            match action {
                "hover" | "leave" => {
                    if p.model.point(value.parse().ok()) {
                        p.light(true);
                    }
                }
                "type" => {
                    p.search.setStringValue(&NSString::from_str(value));
                    p.searched();
                }
                "key" => p.key(value, false),
                _ => {}
            }
        }
    }
    #[cfg(debug_assertions)]
    pub fn review_tab(&self, action: &str, index: usize) {
        let windows = tab_windows(&self.window);
        let Some(window) = windows.get(index) else {
            return;
        };
        match action {
            "select" => show_in_tab_group(window),
            "close" => request_close(window),
            // The tab at `index` of the strip as the pointer over it.
            "hover" => {
                if let Some(tab) = strip_tabs(&self.tabs).get(index) {
                    tab.hover(true);
                }
            }
            // The strip's last own button (New Project) as the pointer
            // over it.
            "hovertool" => {
                let cell = self
                    .tabs
                    .subviews()
                    .to_vec()
                    .into_iter()
                    .filter(|v| !v.isKindOfClass(TabView::class()))
                    .flat_map(|holder| holder.subviews().to_vec())
                    .filter_map(|v| v.downcast::<TabView>().ok())
                    .last();
                if let Some(cell) = cell {
                    cell.hover(true);
                }
            }
            "left" => move_tab(window, -1),
            "right" => move_tab(window, 1),
            "dragleft" | "dragright" | "holdleft" | "holdright" | "press" => review_drag(
                &self.tabs,
                window.windowNumber(),
                action.ends_with("right"),
                if action.starts_with("hold") { 4. } else { 0.3 },
                action == "press",
            ),
            "out" => detach_tab(&window),
            // Every other editor window joins this one's group again, as
            // dragging its tab back in (or Window ▸ Merge All Windows) does.
            "merge" => {
                let app = NSApplication::sharedApplication(self.window.mtm());
                let own = self.window.tabbingIdentifier();
                for other in app.windows().to_vec() {
                    if other.windowNumber() != self.window.windowNumber()
                        && other.tabbingIdentifier() == own
                        && other.isVisible()
                        && !windows
                            .iter()
                            .any(|w| w.windowNumber() == other.windowNumber())
                    {
                        self.window
                            .addTabbedWindow_ordered(&other, NSWindowOrderingMode::Above);
                    }
                }
            }
            _ => {}
        }
    }
    /// Development builds: the window's whole AppKit view tree (class, frame,
    /// hidden), from the theme frame down, so a review can show which system
    /// materials and controls really exist without activating the window.
    #[cfg(debug_assertions)]
    pub fn view_tree(&self) -> String {
        fn walk(view: &NSView, depth: usize, out: &mut String) {
            let f = view.frame();
            out.push_str(&format!(
                "{}{} [{:.0},{:.0} {:.0}x{:.0}]{}\n",
                "  ".repeat(depth),
                view.class().name().to_string_lossy(),
                f.origin.x,
                f.origin.y,
                f.size.width,
                f.size.height,
                if view.isHidden() { " hidden" } else { "" },
            ));
            for child in view.subviews().to_vec() {
                walk(&child, depth + 1, out);
            }
        }
        // Who has the keyboard comes first: a text view that took it would
        // swallow the editor's shortcuts.
        let mut out = format!(
            "first responder: {}\n",
            self.window.firstResponder().map_or("none".into(), |r| r
                .class()
                .name()
                .to_string_lossy()
                .into_owned())
        );
        if let Some(root) = self
            .window
            .contentView()
            .and_then(|c| unsafe { c.superview() })
        {
            walk(&root, 0, &mut out);
        }
        out
    }
    /// Current toolbar title and subtitle (tests, accessibility checks).
    pub fn document_title(&self) -> (String, String) {
        self.document.borrow().clone()
    }
    pub fn update_tokens(&mut self, t: Tokens) {
        if let Some(update) = &self.native_style {
            update(&t, &self.look);
        }
        appearance(&self.window, &t);
        ground_with_controls(&self.window, &self.backdrop, &t, &self.control_styles);
        if let Some(layer) = self.viewer.layer() {
            layer.setBackgroundColor(Some(&native_color(t.viewer_surround()).CGColor()));
        }
        for (popup, surface) in [
            (&self.palette, Surface::Palette),
            (&self.fields, Surface::Menu),
        ] {
            popup.borrow_mut().update_tokens(&t, surface);
        }
        self.tokens = t;
        if let Some(item) = self._delegate.make_cached(objc2_foundation::ns_string!("export"))
            && !self
                .control_styles
                .resolve(&self.tokens, "button", "toolbar", "toolbar.export")
                .wants_flat_native_replacement()
        {
            item.setBackgroundTintColor(Some(&native_color(self.tokens.colors.accent)));
        }
        if let Some(launcher) = agent_launcher_button(&self._toolbar) {
            launcher.set_tokens(self.tokens.clone());
        }
        // Rebuild token-coloured notices and the timer's captured appearance.
        if let Some(timer) = self.agent_timer.take() {
            timer.invalidate();
        }
        self.paint_agent_status(self.agent_status.clone(), true);
        // The sidebar material follows the appearance and transparency setting.
        if let Some(view) = self.sidebar.borrow_mut().take() {
            view.removeFromSuperview();
        }
        self.sync_sidebar();
        if !self.control_styles.is_empty() {
            let registry = self.control_styles.clone();
            self.apply_control_styles_inner(&registry, true);
        }
        self.sync_toolbar_glass_visibility();
        self.tabs_shown.borrow_mut().1 = -1.0;
        self.sync_tabs();
    }
    pub fn replayed(&mut self, token: u64) {
        let effects = self.resolver.replayed(token);
        self.effects(effects);
    }
    /// Every key the shell still holds for the text being edited reaches it
    /// now, in the order typed: keys held for a field on its way, the one
    /// posted for replay, and those queued behind it. Whatever ends the edit
    /// (Escape, Command-Return, a click elsewhere, another tool) then reads
    /// all of them; none is left to land on the canvas as a shortcut after.
    /// Stops at a key that waits on a command's answer.
    pub fn flush_typing(host: &Rc<RefCell<Self>>) {
        {
            let Ok(mut h) = host.try_borrow_mut() else {
                return;
            };
            let field = h.window.firstResponder().is_some_and(|r| unsafe {
                msg_send![&*r, isKindOfClass: NSTextView::class()]
            });
            if !field {
                return;
            }
            // Typed before the field had the keyboard: first in line.
            for event in crate::typing::take_held() {
                h.next_token += 1;
                let token = h.next_token;
                let key = Key {
                    token,
                    chord: chord(&event),
                    field: true,
                    repeat: event.isARepeat(),
                    up: event.r#type() == NSEventType::KeyUp,
                    compat: false,
                };
                h.events.insert(token, event);
                let effects = h.resolver.submit(key);
                h.effects(effects);
            }
        }
        Self::deliver_waiting(host);
    }
    /// Hands every key already waiting its replay to the window now, in
    /// order, each freeing the next; stops at one that waits on a command's
    /// answer. One key per run-loop turn let typing fall seconds behind a
    /// slow frame, and what came after it (Escape's blurField) land on the
    /// next text. A key typed for a text that has since lost the keyboard
    /// goes nowhere (it would be a shortcut on the canvas).
    fn deliver_waiting(host: &Rc<RefCell<Self>>) {
        // Bounded: a key handed over can queue no more than it was.
        for _ in 0..4096 {
            let next = {
                let Ok(mut h) = host.try_borrow_mut() else {
                    return;
                };
                h.take_in_flight().map(|(token, event)| {
                    let stale = h.typed.remove(&token) && !h.text_has_keyboard();
                    (token, event, stale)
                })
            };
            let Some((token, event, stale)) = next else { return };
            if !stale {
                send_replayed(&event, Some(host));
            }
            let Ok(mut h) = host.try_borrow_mut() else {
                return;
            };
            h.replayed(token);
        }
    }
    /// Whether a text field in this window has the keyboard.
    fn text_has_keyboard(&self) -> bool {
        self.window.firstResponder().is_some_and(|r| unsafe {
            msg_send![&*r, isKindOfClass: NSTextView::class()]
        })
    }
    pub(crate) fn shell_owns_history(&self) -> bool {
        self.window.firstResponder().is_some_and(|r| {
            std::ptr::eq(&*self.gpui as *const _ as *const NSResponder, &*r)
        })
    }
    /// The key posted for replay that has not reached the window yet, its
    /// posting withdrawn; one already replayed completes here and the next
    /// is looked at.
    fn take_in_flight(&mut self) -> Option<(u64, Retained<NSEvent>)> {
        loop {
            let token = self.resolver.waiting_replay()?;
            let event = self.in_flight.remove(&token)?;
            let posted = self
                ._target
                .ivars()
                .replays
                .borrow_mut()
                .remove(&(Retained::as_ptr(&event) as usize))
                .is_some();
            if posted {
                unsafe {
                    let _: () = msg_send![
                        NSObject::class(),
                        cancelPreviousPerformRequestsWithTarget: &*self._target,
                        selector: sel!(replayEvent:),
                        object: &*event
                    ];
                }
                return Some((token, event));
            }
            self.replayed(token);
        }
    }
    pub fn resolve(&mut self, token: u64, handled: bool) {
        let effects = self.resolver.resolve(token, handled);
        self.effects(effects);
    }
    /// Retained below-slot layer; the app configures the service presenter.
    /// Opt in to a clipped content layer. Standalone shell keeps its placeholder.
    pub fn viewer_transform(&mut self, dimensions: [f64; 2], zoom: Option<f64>, pan: [f64; 2]) {
        if self.viewer_transform.is_none() {
            viewer_slot::clip(&self.viewer, &self.layer, self.tokens.viewer_surround());
        }
        if self.viewer_transform != Some((dimensions, zoom, pan)) {
            // Re-place the content layer on the next composition frame.
            self.last_geometry = None;
        }
        self.viewer_transform = Some((dimensions, zoom, pan));
    }
    /// Keep the current drawable while pointer navigation scales/pans its cached pixels.
    pub fn defer_viewer_raster(&mut self, active: bool) {
        if active {
            if self.viewer_raster.is_none() {
                if let Some((_, cached, old_zoom, old_pan)) = &self.viewer_cover {
                    self.viewer_raster = Some((*cached, *old_zoom, *old_pan));
                } else if let (Some(Some(g)), Some((dimensions, Some(zoom), pan))) =
                    (self.last_geometry, self.viewer_transform)
                {
                    let mut cached = g;
                    if let Some(crop) = g.crop {
                        let size = self.layer.drawable_size();
                        let slot = [g.frame.size.width, g.frame.size.height];
                        let x = (slot[0] - dimensions[0] * zoom) / 2. + pan[0] + crop[0] as f64 / g.scale;
                        let top = (slot[1] - dimensions[1] * zoom) / 2. + pan[1] + crop[1] as f64 / g.scale;
                        cached.layer = NSRect::new(
                            NSPoint::new(x, slot[1] - top - size.height / g.scale),
                            NSSize::new(size.width / g.scale, size.height / g.scale),
                        );
                    }
                    self.viewer_raster = Some((cached, zoom, pan));
                }
            }
        } else if self.viewer_raster.take().is_some() {
            self.last_geometry = None;
        }
    }
    /// Apply cached placement in the input transaction, alongside the overlay.
    /// Returns `true` when a cropped cached raster moved past its edges and no
    /// background refresh is already in flight, so the caller can stage a
    /// replacement layer behind the smoothly sliding cover without freezing or
    /// snapping the visible pixels.
    pub fn place_cached_viewer(&mut self) -> bool {
        let Some((_, Some(zoom), pan)) = self.viewer_transform else {
            return false;
        };
        let Some(r) = self.viewer_rect.get() else {
            return false;
        };
        let slot = [r.w as f64, r.h as f64];
        let target = self.viewer_geometry();
        if let Some((cover, cached, old_zoom, old_pan)) = &self.viewer_cover {
            let cached = *cached;
            let frame = cached_zoom_frame(cached.layer, slot, zoom / old_zoom, *old_pan, pan);
            unsafe {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                let _: () = msg_send![cover.as_ptr() as *mut AnyObject, setFrame:frame];
                CATransaction::commit();
            }
            return false;
        }
        if let Some((cached, old_zoom, old_pan)) = self.viewer_raster {
            let frame = cached_zoom_frame(cached.layer, slot, zoom / old_zoom, old_pan, pan);
            unsafe {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                let _: () = msg_send![self.layer.as_ptr() as *mut AnyObject, setFrame:frame];
                CATransaction::commit();
            }
            return target.is_some_and(|g| !cached_raster_covers(cached, frame, g));
        }
        false
    }
    /// Render the settled size below the cached composite. Reveal only a complete frame.
    pub fn stage_viewer_raster(&mut self, layer: metal::MetalLayer) -> bool {
        let target = self.viewer_geometry();
        let staged = target.and_then(|t| {
            let (_, Some(z), p) = self.viewer_transform? else {
                return None;
            };
            Some((t, z, p))
        });
        let cached_for_cover = match self.viewer_raster.take() {
            Some(cached) => Some(cached),
            None => {
                // Re-settling while a live cover is still waiting on an older
                // background tile: replace the hidden staging layer for the
                // final target while keeping the cover on top.
                if self.viewer_cover.is_some() && self.viewer_staged != staged {
                    None
                } else {
                    return false;
                }
            }
        };
        // Configure the target before the worker can acquire its first drawable.
        // A default-size first frame must never qualify for the atomic reveal.
        unsafe {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(target) = target {
                let _: () = msg_send![layer.as_ptr() as *mut AnyObject, setFrame:target.layer];
                layer.set_contents_scale(target.scale);
                layer.set_drawable_size(core_graphics::geometry::CGSize::new(
                    target.layer.size.width * target.scale,
                    target.layer.size.height * target.scale,
                ));
                self.viewer_crop.set(target.crop);
            }
            let _: () = msg_send![layer.as_ptr() as *mut AnyObject, setHidden:true];
            if let Some((cover, _, _, _)) = &self.viewer_cover {
                // Re-settled while a previous cover is still visible: keep the
                // cover on top, replace the hidden staging layer below it, and
                // retarget the viewer to the newest zoom/pan.
                let old_staging = self.layer.as_ptr() as *mut AnyObject;
                let _: () = msg_send![old_staging, removeFromSuperlayer];
                let _: () = msg_send![old_staging, setDevice:std::ptr::null::<AnyObject>()];
                if let Some(root) = self.viewer.layer() {
                    let _: () = msg_send![
                        &*root,
                        insertSublayer:layer.as_ptr() as *mut AnyObject,
                        below:cover.as_ptr() as *mut AnyObject
                    ];
                }
            } else {
                let old = self.layer.as_ptr() as *mut AnyObject;
                if let Some(root) = self.viewer.layer() {
                    let _: () = msg_send![
                        &*root,
                        insertSublayer:layer.as_ptr() as *mut AnyObject,
                        below:old
                    ];
                }
            }
            CATransaction::commit();
        }
        if self.viewer_cover.is_none()
            && let Some((g, zoom, pan)) = cached_for_cover
        {
            self.viewer_cover = Some((self.layer.clone(), g, zoom, pan));
        }
        self.viewer_staged = staged;
        self.layer = layer;
        self.last_geometry = None;
        true
    }
    pub fn reveal_viewer_raster(&mut self) {
        let Some((cover, _, _, _)) = self.viewer_cover.take() else {
            return;
        };
        let staged = self.viewer_staged.take();
        let moved = staged.and_then(|(sg, sz, sp)| {
            let (_, Some(zoom), pan) = self.viewer_transform? else {
                return None;
            };
            let r = self.viewer_rect.get()?;
            let delta = (zoom - sz).abs() > 1e-6
                || (pan[0] - sp[0]).abs() > 0.25
                || (pan[1] - sp[1]).abs() > 0.25;
            delta.then(|| {
                let frame =
                    cached_zoom_frame(sg.layer, [r.w as f64, r.h as f64], zoom / sz, sp, pan);
                (sg, sz, sp, frame)
            })
        });
        unsafe {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some((_, _, _, frame)) = moved {
                let _: () = msg_send![self.layer.as_ptr() as *mut AnyObject, setFrame:frame];
            }
            let _: () = msg_send![self.layer.as_ptr() as *mut AnyObject, setHidden:false];
            let _: () = msg_send![cover.as_ptr() as *mut AnyObject, removeFromSuperlayer];
            // The replacement is now the sole primary layer. Release the
            // retired layer's drawable pool even if a submitted frame still
            // temporarily retains the layer itself.
            let _: () = msg_send![cover.as_ptr() as *mut AnyObject, setDevice:std::ptr::null::<AnyObject>()];
            CATransaction::commit();
        }
        if let Some((sg, sz, sp, _)) = moved {
            self.viewer_raster = Some((sg, sz, sp));
        } else {
            self.viewer_raster = None;
        }
        debug_assert!(self.viewer_cover.is_none(), "settled viewer retains a staging surface");
    }
    /// The highest zoom the display can show `dimensions` at.
    pub fn viewer_zoom_limit(&self, dimensions: [f64; 2]) -> f64 {
        zoom_limit(dimensions, self.window.backingScaleFactor())
    }
    /// What a key the app sends itself needs: this window and the shell's
    /// key monitor (take them, then send with no borrow of the host held).
    pub fn synthetic_key_target(
        &self,
    ) -> (
        Retained<NSWindow>,
        Option<block2::RcBlock<dyn Fn(std::ptr::NonNull<NSEvent>) -> *mut NSEvent>>,
    ) {
        (self.window.clone(), self.key_monitor.clone())
    }
    pub fn add_bindings(&mut self, bindings: impl IntoIterator<Item = crate::keyboard::Binding>) {
        self.contributed.extend(bindings);
        self.rebuild_bindings(crate::keymap::current());
    }
    fn rebuild_bindings(&mut self, base: Vec<crate::keyboard::Binding>) {
        self.resolver.bindings = base;
        self.resolver
            .bindings
            .extend(self.contributed.iter().cloned());
        self.resolver
            .bindings
            .sort_by_key(|b| std::cmp::Reverse(b.priority));
    }
    /// A new keymap: keys resolve against `table` (with the extensions'
    /// rows), and the menu bar and palette show its keys.
    pub fn set_keymap(&mut self, table: Vec<crate::keyboard::Binding>) {
        crate::keymap::set_current(table.clone());
        self.rebuild_bindings(table);
        self.palette.borrow_mut().shortcuts = shortcut_glyphs();
        install_menus();
    }
    /// The next key pressed is sent as `shortcuts.recorded` with its chord
    /// (Escape included, which cancels) instead of running anything.
    pub fn record_next_key(&mut self, on: bool) {
        self.recording = on;
    }
    /// The view native surfaces install beside the viewer, below GPUI.
    pub fn native_container(&self) -> Retained<NSView> {
        self.content.clone()
    }
    pub fn set_contributed_bindings(
        &mut self,
        owner: &str,
        bindings: impl IntoIterator<Item = crate::keyboard::Binding>,
    ) {
        self.contributed.retain(|b| !b.id.starts_with(owner));
        self.add_bindings(
            bindings
                .into_iter()
                .filter(|binding| !settings_accelerator(&menu::accelerator(&binding.chord))),
        );
    }
    pub fn viewer_layer(&self) -> metal::MetalLayer {
        self.layer.clone()
    }
    /// The viewer's view: the app draws the on-canvas outline in its layer.
    pub fn viewer_view(&self) -> Retained<NSView> {
        self.viewer.clone()
    }
    /// A closed document must not leave its drawable pool in the Home
    /// window. The presenter and placement binding release their old layer
    /// separately; the next layout sizes this fresh, configured layer.
    pub fn replace_viewer_layer(&mut self, layer: metal::MetalLayer) {
        self.viewer_raster = None;
        self.reveal_viewer_raster();
        unsafe {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let old = self.layer.as_ptr() as *mut AnyObject;
            let _: () = msg_send![old, removeFromSuperlayer];
            if self.viewer_transform.is_some() {
                if let Some(root) = self.viewer.layer() {
                    let _: () = msg_send![&*root, addSublayer:layer.as_ptr() as *mut AnyObject];
                }
            } else {
                let _: () = msg_send![&*self.viewer, setLayer:layer.as_ptr() as *mut AnyObject];
            }
            CATransaction::commit();
        }
        self.layer = layer;
        self.last_geometry = None;
    }
    pub fn set_viewer_label(&self, label: &str) {
        self.viewer
            .setAccessibilityLabel(Some(&NSString::from_str(label)));
    }
    /// Where the pointer is now, in the window content's points (top-left),
    /// read from AppKit: GPUI's last pointer position is stale when the
    /// pointer came in without the window seeing it move (an app switch).
    pub fn pointer(&self) -> (f32, f32) {
        let p = self
            .gpui
            .convertPoint_fromView(self.window.mouseLocationOutsideOfEventStream(), None);
        let y = if self.gpui.isFlipped() {
            p.y
        } else {
            self.gpui.bounds().size.height - p.y
        };
        (p.x as f32, y as f32)
    }
    pub fn toolbar_inset(&self) -> f32 {
        toolbar_top_inset(
            (self.gpui.bounds().size.height - self.window.contentLayoutRect().size.height) as f32,
            self.is_fullscreen(),
            self.window.toolbar().is_some_and(|tb| tb.isVisible()),
            &self.tokens.metrics,
        )
    }
    /// P-120: returns `Moved` only when the viewer slot's frame, layer frame,
    /// drawable size or visibility changed, so GPUI blocks on the composition
    /// transaction only on those frames.
    /// Where the viewer slot stands for what GPUI last laid out.
    fn viewer_geometry(&self) -> Option<SlotGeometry> {
        let h = self.content.bounds().size.height;
        self.viewer_rect.get().map(|r| {
            let scale = self.window.backingScaleFactor();
            let (canvas, pan) = if let Some((dimensions, zoom, pan)) = self.viewer_transform {
                let fit = (r.w as f64 / dimensions[0]).min(r.h as f64 / dimensions[1]);
                let zoom = zoom.unwrap_or(fit).min(zoom_limit(dimensions, scale));
                ([dimensions[0] * zoom, dimensions[1] * zoom], pan)
            } else {
                ([r.w as f64, r.h as f64], [0., 0.])
            };
            let (layer, crop) = viewer_window([r.w as f64, r.h as f64], canvas, scale, pan);
            // The slot sits a border inside its panel: its corners are the
            // panel's less that.
            let m = &self.tokens.metrics;
            let radius = f64::from((m.panel_radius - m.border).max(0.));
            let corners = self
                .viewer_corners
                .get()
                .map(|on| if on { radius } else { 0. });
            SlotGeometry {
                frame: rect(r, h),
                layer,
                scale,
                crop,
                corners,
            }
        })
    }
    pub(crate) fn stage_native_panels(&self, geometry: &NativePanelGeometry) {
        let changed = geometry.bodies != *self.native_panels.borrow()
            || geometry.clips != *self.native_panel_clips.borrow()
            || geometry.fades != *self.native_panel_fades.borrow();
        self.staged_native_panels.replace(changed.then(|| geometry.clone()));
    }

    /// Tell the compositor before touching a slot so it can acquire a
    /// drawable that will be presented with the same transaction.
    fn pending(&self) -> bool {
        self.last_geometry != Some(self.viewer_geometry())
            || self.staged_native_panels.borrow().is_some()
            || self.native_pending.as_ref().is_some_and(|pending| pending())
    }
    fn present(&mut self) -> gpui_macos::composition::SlotChange {
        let geometry = self.viewer_geometry();
        if let (Some((cover, cached, old_zoom, old_pan)), Some((_, Some(zoom), pan)), Some(r)) = (
            &self.viewer_cover,
            self.viewer_transform,
            self.viewer_rect.get(),
        ) {
            let cached = *cached;
            let frame = cached_zoom_frame(
                cached.layer,
                [r.w as f64, r.h as f64],
                zoom / old_zoom,
                *old_pan,
                pan,
            );
            unsafe {
                let _: () = msg_send![cover.as_ptr() as *mut AnyObject, setFrame:frame];
            }
        }
        let moved = self.last_geometry != Some(geometry);
        if moved {
            if let Some(g) = geometry {
                if self.viewer_cover.is_some() {
                    self.viewer.setHidden(false);
                    self.viewer.setFrame(g.frame);
                    viewer_slot::round(&self.viewer, g.corners);
                } else {
                    viewer_slot::show(&self.viewer, &self.layer, true);
                    self.viewer.setFrame(g.frame);
                    viewer_slot::round(&self.viewer, g.corners);
                    // Without a transform the Metal layer is the view's own backing
                    // layer and AppKit sizes it; framing it here would move it to
                    // the content view's origin (the stray lower-left rectangle).
                    if self.viewer_transform.is_some() {
                        let layer_frame = if let (
                            Some((cached, old_zoom, old_pan)),
                            Some((_, Some(zoom), pan)),
                            Some(r),
                        ) = (
                            self.viewer_raster,
                            self.viewer_transform,
                            self.viewer_rect.get(),
                        ) {
                            cached_zoom_frame(
                                cached.layer,
                                [r.w as f64, r.h as f64],
                                zoom / old_zoom,
                                old_pan,
                                pan,
                            )
                        } else {
                            g.layer
                        };
                        unsafe {
                            let _: () = msg_send![self.layer.as_ptr() as *mut AnyObject,setFrame:layer_frame];
                        }
                    }
                    self.layer.set_contents_scale(g.scale);
                    self.viewer_crop.set(g.crop);
                    if self.viewer_raster.is_none() {
                        // CAMetalLayer posts no KVO for drawableSize; the engine's
                        // output binding observes it, so announce the change here.
                        let key = NSString::from_str("drawableSize");
                        let layer = self.layer.as_ptr() as *mut AnyObject;
                        unsafe {
                            let _: () = msg_send![layer, willChangeValueForKey: &*key];
                        }
                        self.layer
                            .set_drawable_size(core_graphics::geometry::CGSize::new(
                                g.layer.size.width * g.scale,
                                g.layer.size.height * g.scale,
                            ));
                        unsafe {
                            let _: () = msg_send![layer, didChangeValueForKey: &*key];
                        }
                    }
                }
            } else {
                viewer_slot::show(&self.viewer, &self.layer, false);
            }
            self.last_geometry = Some(geometry);
        }
        let native_changed = self.sync_native_panels();
        let mut order = vec![
            gpui_macos::composition::AccessibilityItem::RemainingGpui,
            gpui_macos::composition::AccessibilityItem::Native(self.viewer.clone()),
        ];
        order.extend(
            self.native_accessibility
                .iter()
                .cloned()
                .map(gpui_macos::composition::AccessibilityItem::Native),
        );
        gpui_macos::composition::publish_accessibility(&self.gpui, order);
        (moved || native_changed).into()
    }
    /// Commit staged native panel geometry and run `native_present`, even when
    /// the compositor is not presenting frames (e.g. an occluded window
    /// answering an agent `capture_panel` or `get_panel_state` call).
    pub fn sync_native_panels(&mut self) -> bool {
        let panels = self.staged_native_panels.get_mut().take();
        let panels_moved = panels.is_some();
        if let Some(panels) = panels {
            self.native_panels.replace(panels.bodies);
            self.native_panel_clips.replace(panels.clips);
            self.native_panel_fades.replace(panels.fades);
        }
        let bounds = self.gpui.bounds().size;
        let native = self
            .native_present
            .as_ref()
            .is_some_and(|present| present(bounds.width, bounds.height));
        panels_moved || native
    }
    /// Where the window stands. A tab the group is not showing keeps the
    /// frame it had when it was last shown: its group's frame is the shown
    /// tab's, so a relaunch puts the group where it was (PM-292).
    pub fn frame(&self) -> [f64; 4] {
        let shown = unsafe {
            let group: *mut AnyObject = msg_send![&*self.window, tabGroup];
            let window: *mut NSWindow = if group.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![group, selectedWindow]
            };
            window.as_ref().map(|w| w.frame())
        };
        let f = shown.unwrap_or_else(|| self.window.frame());
        [f.origin.x, f.origin.y, f.size.width, f.size.height]
    }
    /// The other tabs of this window's group record their state again (the
    /// group moved or changed size: they share its frame).
    pub fn persist_other_tabs(&self) {
        let own = self.window.windowNumber();
        for tab in tab_windows(&self.window) {
            if tab.windowNumber() != own {
                route(tab.windowNumber(), "persistSession".into());
            }
        }
    }
    pub fn is_fullscreen(&self) -> bool {
        self.window
            .styleMask()
            .contains(NSWindowStyleMask::FullScreen)
    }
    pub fn is_key(&self) -> bool {
        self.window.isKeyWindow()
    }
    pub fn set_window_id(&self, id: u64) {
        WINDOW_IDS.with(|m| m.borrow_mut().insert(self.window.windowNumber(), id));
    }
    /// Session id of the first window in this window's native tab group, if this
    /// window is a non-leading tab.
    /// The pages open in this window's strip, by id.
    pub fn page_ids(&self) -> Vec<String> {
        self.pages
            .borrow()
            .0
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }
    /// This window's place in its tab group's strip (0 when alone).
    pub fn tab_index(&self) -> usize {
        tab_windows(&self.window)
            .iter()
            .position(|w| w.windowNumber() == self.window.windowNumber())
            .unwrap_or(0)
    }
    pub fn tab_leader(&self) -> Option<u64> {
        let tabs = self.window.tabbedWindows()?;
        let first = tabs.to_vec().into_iter().next()?;
        if first.windowNumber() == self.window.windowNumber() {
            return None;
        }
        WINDOW_IDS.with(|m| m.borrow().get(&first.windowNumber()).copied())
    }
    /// Restores a saved frame, kept on screen.
    pub fn apply_frame(&self, frame: [f64; 4], fullscreen: bool) {
        let mtm = MainThreadMarker::new().unwrap();
        let screens: Vec<[f64; 4]> = NSScreen::screens(mtm)
            .to_vec()
            .iter()
            .map(|s| {
                let v = s.visibleFrame();
                [v.origin.x, v.origin.y, v.size.width, v.size.height]
            })
            .collect();
        let f = crate::session::constrain_to_screens(crate::session::sane_frame(frame), &screens);
        self.window.setFrame_display(
            NSRect::new(NSPoint::new(f[0], f[1]), NSSize::new(f[2], f[3])),
            true,
        );
        if fullscreen && !self.is_fullscreen() {
            unsafe {
                let _: () = msg_send![&*self.window,performSelector:sel!(toggleFullScreen:),withObject:std::ptr::null::<AnyObject>(),afterDelay:0.0f64];
            }
        }
    }
    /// New windows cascade from `from` (the current key editor window).
    pub fn cascade_from(&self, from: [f64; 4]) {
        let top_left = NSPoint::new(from[0], from[1] + from[3]);
        let next = self.window.cascadeTopLeftFromPoint(top_left);
        self.window.cascadeTopLeftFromPoint(next);
    }
    /// Joins the native tab group of the window with session id `leader`.
    /// Deferred to the next run-loop turn: during launch/restore neither window
    /// is on screen yet, and AppKit then groups them without showing the tab
    /// bar (shell 2's restored-tab-group bug).
    pub fn join_tabs(&self, leader: u64) {
        *self._target.ivars().join.borrow_mut() = Some((leader, self.window.clone()));
        unsafe {
            let _: () = msg_send![&*self._target,performSelector:sel!(joinPendingTab:),withObject:std::ptr::null::<AnyObject>(),afterDelay:0.0f64];
        }
    }
    /// Number of windows in this window's native tab group and whether the
    /// tab bar shows (1 / false for a lone window).
    pub fn tab_info(&self) -> (usize, bool) {
        let count = self.window.tabbedWindows().map_or(1, |t| t.count());
        let visible = unsafe {
            let group: *mut AnyObject = msg_send![&*self.window, tabGroup];
            !group.is_null() && msg_send![group, isTabBarVisible]
        };
        (count, visible)
    }
    /// Publishes the window's shell state to menus/palette and syncs toolbar toggles.
    pub fn publish_menu_state(&self, state: &MenuState) {
        self.sync_tabs();
        if self.menu_state.borrow().as_ref() == Some(state) {
            return;
        }
        MENU_STATES.with(|m| {
            m.borrow_mut()
                .insert(self.window.windowNumber(), state.clone())
        });
        *self.menu_state.borrow_mut() = Some(state.clone());
        sync_context_menus();
        self.enable_tools(&state.disabled);
    }
    /// Selects the toolbar tool for a `tool*` command (keyboard/menu/palette).
    /// A tool with no gesture yet dims in the toolbar like its menu row.
    fn enable_tools(&self, disabled: &std::collections::BTreeSet<String>) {
        *self.disabled_tools.borrow_mut() = disabled.clone();
        toolbar_source::sync(self);
        if let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref() {
            flat.sync_enabled(disabled);
        }
        if let Some(add_menu) = toolbar_menu_for(&self._delegate, &self._toolbar, "add") {
            let three_d = !disabled.contains("studio.view");
            for row in add_menu.itemArray().to_vec() {
                if row.tag() == ADD_3D_TAG {
                    row.setHidden(!three_d);
                    if !row.isSeparatorItem() {
                        row.setEnabled(three_d);
                    }
                    continue;
                }
                let command: Option<Retained<NSString>> =
                    unsafe { row.representedObject().map(|o| Retained::cast_unchecked(o)) };
                if let Some(command) = command {
                    row.setEnabled(!disabled.contains(&command.to_string()));
                }
            }
        }
        for item in self._toolbar.items().to_vec() {
            if item.itemIdentifier().to_string() == "tools"
                && let Some((normal, vector)) = self.tool_groups()
            {
                let mapped = self._target.ivars().tool_segments.borrow();
                for (seg_idx, &tool_idx) in mapped.iter().enumerate() {
                    if let Some((command, _, _)) = TOOLS.get(tool_idx) {
                        normal.setEnabled_forSegment(!disabled.contains(*command), seg_idx as isize);
                    }
                }
                if let Some(control) = vector_segments(&vector) {
                    for (index, (command, _, _)) in VECTOR_TOOLS.iter().enumerate() {
                        control.setEnabled_forSegment(!disabled.contains(*command), index as isize);
                    }
                }
            }
        }
        if let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref() {
            flat.sync_enabled(disabled);
        }
    }
    /// Checks the Shape variant in its segment menu and shows its symbol.
    pub fn select_shape(&self, variant: &str) {
        *self.shape_variant.borrow_mut() = variant.to_owned();
        if let Some(menu) = self._delegate.ivars().shape_menu.borrow().as_ref() {
            update_shape_menu(menu, variant);
        }
        if let Some((control, _)) = self.tool_groups() {
            let mapped = self._target.ivars().tool_segments.borrow();
            if let Some(seg) = mapped.iter().position(|&m| m == SHAPE_SEGMENT as usize) {
                show_shape_at(&control, seg as isize, variant);
            }
        }
        if let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref() {
            flat.sync_shape_variant(variant);
        }
    }
    /// The Tools item's tool segments and vector group.
    fn tool_groups(&self) -> Option<(Retained<SegmentedControl>, Retained<NSStackView>)> {
        self._delegate.ivars().tool_groups.borrow().clone()
    }
    /// The Tools item shows `TOOLS[tools]` in that order, the active tool
    /// still lit and Select and Shape keeping their variant menus.
    fn set_tool_segments(&self, tools: &[isize]) {
        let Some((control, _)) = self.tool_groups() else {
            return;
        };
        *self._target.ivars().tool_segments.borrow_mut() =
            tools.iter().map(|&t| t as usize).collect();
        let count = control.segmentCount();
        if (0..count).map(|i| control.tagForSegment(i)).eq(tools.iter().copied()) {
            return;
        }
        let lit = control.selectedSegment();
        let lit = (lit >= 0).then(|| control.tagForSegment(lit));
        control.setSegmentCount(tools.len() as isize);
        let menus = self._delegate.ivars().variant_menus.borrow();
        for (segment, &tool) in tools.iter().enumerate() {
            let segment = segment as isize;
            show_tool_segment(&control, segment, tool, &self.tokens);
            match menus.iter().find(|(t, _)| *t == tool) {
                Some((_, menu)) => control.set_variants(segment, menu),
                None => {
                    control.setMenu_forSegment(None, segment);
                    control.setShowsMenuIndicator_forSegment(false, segment);
                }
            }
        }
        control.setSelectedSegment(lit.and_then(|t| tool_segment(&control, t)).unwrap_or(-1));
        control.sizeToFit();
    }
    /// Checks the timeline's edit tool (`split`) in the Select segment's
    /// menu and shows its symbol there. The trim tools other keymaps reach
    /// (Ripple, Slip, Slide) show the trim glyph with no row checked.
    pub fn select_timeline_tool(&self, tool: &str) {
        let command = format!("timeline.tool:{tool}");
        let (label, glyph) = menu::TIMELINE_TOOLS
            .iter()
            .find(|(c, ..)| *c == command)
            .map_or(("", "timeline.trim"), |(_, label, _, glyph, _)| {
                (*label, *glyph)
            });
        let title = match tool {
            "selection" => TOOLS[SELECT_SEGMENT as usize].2.to_owned(),
            "split" => "Select: Blade (C)".to_owned(),
            _ if label.is_empty() => format!("Select: {}{}", tool[..1].to_uppercase(), &tool[1..]),
            _ => format!("Select: {label}"),
        };
        if let Some(menu) = self._delegate.ivars().select_menu.borrow().as_ref() {
            for entry in menu.itemArray().to_vec() {
                let on = entry
                    .representedObject()
                    .and_then(|o| o.downcast::<NSString>().ok())
                    .is_some_and(|c| c.to_string() == command);
                entry.setState(if on {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
        }
        for item in self._toolbar.items().to_vec() {
            if item.itemIdentifier().to_string() != "tools" {
                continue;
            }
            let Some((control, _)) = self.tool_groups() else {
                continue;
            };
            let Some(seg) = tool_segment(&control, SELECT_SEGMENT) else {
                continue;
            };
            if let Some(menu) = control.menuForSegment(seg) {
                for entry in menu.itemArray().to_vec() {
                    let on = entry
                        .representedObject()
                        .and_then(|o| o.downcast::<NSString>().ok())
                        .is_some_and(|c| c.to_string() == command);
                    entry.setState(if on {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                }
            }
            let image = toolbar_symbol(glyph, &title, &self.tokens);
            control.set_segment_image(seg, &image, &title);
            control.setToolTip_forSegment(Some(&NSString::from_str(&title)), seg);
        }
        if let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref() {
            flat.sync_timeline_tool(glyph, &title);
        }
        *self.timeline_tool.borrow_mut() = (glyph, title);
    }
    /// Development reviews (`review/toolmenu/<segment>`): opens a tool
    /// segment's variants menu as a press on its chevron does; it closes by
    /// itself after `PM_REVIEW_MENU_SECONDS` (3 s).
    #[cfg(debug_assertions)]
    pub fn review_tool_menu(&self, segment: isize) {
        for item in self._toolbar.items().to_vec() {
            if item.itemIdentifier().to_string() == "tools"
                && let Some((control, _)) = self.tool_groups()
            {
                let index = objc2_foundation::NSNumber::new_isize(segment);
                let _: () = unsafe {
                    msg_send![&control, performSelector: sel!(reviewVariants:), withObject: &*index, afterDelay: 0f64]
                };
            }
        }
    }
    pub fn select_tool(&self, command: &str) {
        *self.selected_tool.borrow_mut() = command.to_owned();
        toolbar_source::sync(self);
        self.vector_points.set(matches!(command, "toolEditPoints" | "toolBend" | "toolCut"));
        let active = |tools: &[(&str, &str, &str)]| {
            tools.iter().position(|(c, _, _)| *c == command).map(|i| i as isize)
        };
        let mapped = self._target.ivars().tool_segments.borrow().clone();
        if let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref() {
            flat.sync_selection(command);
        }
        let tools_mounted = self.control_styles.components.contains_key("toolbar.tools");
        let tools_flat = self
            .control_styles
            .resolve(&self.tokens, "segmented", "toolbar", "toolbar.tools")
            .wants_flat_native_replacement();
        for item in self._toolbar.items().to_vec() {
            if item.itemIdentifier().to_string() != "tools" {
                continue;
            }
            let Some((normal, vector)) = self.tool_groups() else { continue };
            let index = active(&VECTOR_TOOLS);
            normal.setSelectedSegment(
                active(&TOOLS)
                    .and_then(|tool| tool_segment(&normal, tool))
                    .unwrap_or(-1),
            );
            if let Some(control) = vector_segments(&vector) {
                control.setSelectedSegment(index.unwrap_or(-1));
            }
            if tools_mounted {
                continue;
            }
            if tools_flat
                && let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref()
            {
                let flat_view: &NSView = flat;
                item.setBordered(false);
                if !item.view().is_some_and(|view| std::ptr::eq(&*view, flat_view)) {
                    item.setView(Some(flat_view));
                }
                continue;
            }
            let shown: &NSView = if index.is_some() { &vector } else { &normal };
            if !item.view().is_some_and(|view| std::ptr::eq(&*view, shown)) {
                item.setView(Some(shown));
            }
        }
    }

    /// Updates the Shape tool segment's active variant checkmarks (`rect`, `rounded`,
    /// `ellipse`, `polygon`, `star`).
    pub fn set_shape_variant(&self, variant: &str) {
        *self.shape_variant.borrow_mut() = variant.to_owned();
        if let Some(menu) = self._delegate.ivars().shape_menu.borrow().as_ref() {
            update_shape_menu(menu, variant);
        }
        if let Some((control, _)) = self.tool_groups() {
            let mapped = self._target.ivars().tool_segments.borrow();
            if let Some(seg) = mapped.iter().position(|&m| m == SHAPE_SEGMENT as usize) {
                show_shape_at(&control, seg as isize, variant);
            }
        }
        if let Some(flat) = self._delegate.ivars().flat_tools.borrow().as_ref() {
            flat.sync_shape_variant(variant);
        }
    }
    /// Opens the command palette with this window's dynamic rows.
    pub fn open_palette(&mut self, state: &MenuState) {
        let mut choices: Vec<_> = self
            .base_choices
            .iter()
            .cloned()
            .map(Choice::with_after_effects_terms)
            .collect();
        choices.retain(|c| {
            !state
                .disabled
                .contains(menu::split_palette_command(&c.command).0)
        });
        choices.push(Choice::new("Render Pending", "renderPending").within("Export"));
        for (id, title) in &state.panels {
            let open = state.open.contains(id);
            if open && !crate::layout::closable(id) {
                continue;
            }
            choices.push(
                Choice::new(
                    format!("{} {title}", if open { "Hide" } else { "Show" }),
                    format!("panel:toggle:{id}"),
                )
                .within("Panels"),
            );
        }
        choices.extend(self.contributed_choices.iter().cloned().map(|c| {
            if c.category.is_empty() {
                c.within("Extensions")
            } else {
                c
            }
        }));
        choices.extend(state.palette_effects.iter().map(|(id, name)| {
            Choice::new(
                format!("Effect · {name}"),
                menu::palette_command("palette.addEffect", &[serde_json::json!(id)]),
            )
            .within("Effect")
            .on_search()
        }));
        choices.extend(state.palette_layers.iter().map(|(id, name)| {
            Choice::new(
                name.clone(),
                menu::palette_command("palette.selectLayer", &[serde_json::json!(id)]),
            )
            .within("Layer")
            .on_search()
        }));
        for (id, name, _) in &state.workspaces {
            choices.push(Choice::new(name.clone(), format!("workspace:{id}")).within("Workspace"));
        }
        for (label, command) in [
            ("Edit Workspace JSON…", "layout:edit"),
            ("Save Workspace…", "layout:save"),
            ("Reset Workspace", "layout:reset"),
        ] {
            choices.push(Choice::new(label, command).within("Workspace"));
        }
        if self.fields.borrow().model.open {
            self.fields.borrow_mut().hide();
        }
        let mut p = self.palette.borrow_mut();
        if !p.model.open {
            p.model.recents = load_palette_recents();
            p.model.choices = choices;
        }
        p.toggle();
    }
    /// Native context menu at a GPUI point. Empty labels are separators.
    /// Shown on the next run-loop turn so menu tracking never nests inside
    /// GPUI's event dispatch.
    pub fn context_menu(&self, items: &[MenuEntry], x: f32, y: f32) {
        self.context_menu_with_completion(items, x, y, None);
    }
    pub fn context_menu_with_completion(
        &self,
        items: &[MenuEntry],
        x: f32,
        y: f32,
        completion: Option<String>,
    ) {
        let complete = |completion: Option<String>| {
            if let Some(name) = completion {
                self.send_command(&name, vec![]);
            }
        };
        if items.is_empty() {
            complete(completion);
            return;
        }
        // An agent's panel action never leaves a menu on screen.
        let model = menu_model(items);
        if let Some(choice) = crate::agent_menu::claim(&agent_menu_windows(&self.window), &model) {
            if let Some(entry) = choice.and_then(|i| entry_at(items, i)) {
                self._target.send(Command {
                    name: entry.command.clone(),
                    args: vec![],
                    token: None,
                });
            }
            complete(completion);
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        // Match the window (a forced scheme, or the system's).
        menu.setAppearance(Some(&self.window.effectiveAppearance()));
        append_menu(&menu, items, &self._target, mtm);
        let h = self.gpui.bounds().size.height;
        let at = if self.gpui.isFlipped() {
            NSPoint::new(x as f64, y as f64)
        } else {
            NSPoint::new(x as f64, h - y as f64)
        };
        let old = self._target.ivars().pending_menu.borrow_mut()
            .replace((menu, at, self.gpui.clone(), completion));
        complete(old.and_then(|(_, _, _, completion)| completion));
        unsafe {
            let _: () = msg_send![&*self._target,performSelector:sel!(showPendingMenu:),withObject:std::ptr::null::<AnyObject>(),afterDelay:0.0f64];
        }
    }
    /// Save Workspace… : a window-modal sheet attached below the toolbar.
    /// Return = Save (the accent default button), Esc = Cancel. Save sends
    /// `layout:save:<name>`.
    pub fn prompt_workspace_name(&self, workspace: &str) {
        if self.window.attachedSheet().is_some()
            || gpui_macos::child_window::sheet_pending(&self.window)
        {
            return;
        }
        let sheet = workspace_sheet(&self.tokens, &format!("{workspace} Copy"));
        let field = sheet.field.clone();
        let sender = self.sender.clone();
        let handler = block2::RcBlock::new(move |response: NSModalResponse| {
            if response == NSModalResponseOK {
                let mut name = field.stringValue().to_string();
                if name.trim().is_empty() {
                    name = field
                        .placeholderString()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                }
                let _ = sender.try_send(Command {
                    name: format!("layout:save:{name}"),
                    args: vec![],
                    token: None,
                });
            }
        });
        let (on, shown) = (self.window.clone(), sheet.window.clone());
        gpui_macos::child_window::sheet(
            &self.window,
            &sheet.window,
            move || on.beginSheet_completionHandler(&shown, Some(&handler)),
            || {},
        );
        sheet.window.makeFirstResponder(Some(&sheet.field));
        *self.sheet.borrow_mut() = Some(sheet);
    }
    /// Edit Workspace JSON… (S100): the active workspace's definition in a
    /// wide sheet. Apply closes it only when the text is a usable definition
    /// (else the reason shows above the buttons, and nothing changes), then
    /// sends `layout:define` with the text and the definition it started from.
    pub fn edit_workspace_definition(&self, json: &str) {
        if self.window.attachedSheet().is_some()
            || gpui_macos::child_window::sheet_pending(&self.window)
        {
            return;
        }
        let target = definition_sheet(&self.tokens, json);
        let window = target.ivars().window.clone();
        let text = target.ivars().text.clone();
        let original = json.to_owned();
        let sender = self.sender.clone();
        let handler = block2::RcBlock::new(move |response: NSModalResponse| {
            if response == NSModalResponseOK {
                let _ = sender.try_send(Command {
                    name: "layout:define".into(),
                    args: vec![text.string().to_string().into(), original.clone().into()],
                    token: None,
                });
            }
        });
        let (on, shown) = (self.window.clone(), window.clone());
        gpui_macos::child_window::sheet(
            &self.window,
            &window,
            move || on.beginSheet_completionHandler(&shown, Some(&handler)),
            || {},
        );
        window.makeFirstResponder(Some(&target.ivars().text));
        *self.definition.borrow_mut() = Some(target);
    }
    /// Sends `name` once when the key that sent the pending `token` comes up
    /// (or the window stops being key). False: the token has no key event.
    pub fn on_release(&self, token: u64, name: &str, args: Vec<serde_json::Value>) -> bool {
        let Some(event) = self.events.get(&token) else {
            return false;
        };
        if self.up_early.contains(&token) {
            return false;
        }
        self.releases.borrow_mut().insert(
            event.keyCode(),
            Command {
                name: name.into(),
                args,
                token: None,
            },
        );
        true
    }
    /// Queues a command for this window's editor, as a menu item would.
    pub fn send_command(&self, name: &str, args: Vec<serde_json::Value>) {
        let _ = self.sender.try_send(Command {
            name: name.into(),
            args,
            token: None,
        });
    }
    /// Test driver: closes an open context menu and any attached sheet.
    #[doc(hidden)]
    pub fn dismiss_transients(&self) {
        OPEN_MENU.with(|m| {
            if let Some(menu) = &*m.borrow() {
                menu.cancelTracking();
            }
        });
        if let Some(sheet) = self.window.attachedSheet() {
            self.window
                .endSheet_returnCode(&sheet, NSModalResponseCancel);
        }
        for popup in [&self.palette, &self.fields] {
            if popup.borrow().model.open {
                popup.borrow_mut().hide();
            }
        }
    }
    pub fn popup(&mut self, field: bool) {
        let other = if field { &self.palette } else { &self.fields };
        if other.borrow().model.open {
            other.borrow_mut().hide();
        }
        if field && !self.fields.borrow().model.open {
            let mut p = self.fields.borrow_mut();
            p.model.choices = field_choices();
            p.model.grouped = false;
            (p.anchor, p.model.page, p.dismiss) = (None, None, None);
            p.trigger = None;
            p.other_triggers.clear();
            p.configure_field(None);
            p.search
                .setPlaceholderString(Some(&NSString::from_str(FIELD_PLACEHOLDER)));
        }
        let p = if field { &self.fields } else { &self.palette };
        p.borrow_mut().toggle();
    }
    /// A menu a control of ours opens (the font picker): `choices` under
    /// the control at `anchor` (this window's GPUI points), `page` rows at a
    /// time with the search narrowing the rest; `dismiss` is sent if it
    /// closes with nothing chosen.
    /// Opens the field menu under `anchor` (in `owner`'s content points, the
    /// editor window's when `None`). It belongs to that window: it stands
    /// above it (the Agent popover's own menus) and gives it focus back.
    pub fn open_menu(
        &mut self,
        owner: Option<Retained<NSWindow>>,
        choices: Vec<Choice>,
        anchor: Option<crate::layout::Rect>,
        other_triggers: Vec<crate::layout::Rect>,
        page: Option<usize>,
        dismiss: Option<String>,
        placeholder: &str,
        composer: Option<(ComposerPicker, bool)>,
    ) {
        self.open_field_menu(
            owner,
            choices,
            anchor,
            other_triggers,
            page,
            dismiss,
            placeholder,
            composer,
            false,
        );
    }
    pub fn open_add_menu(&mut self, choices: Vec<Choice>, anchor: Option<crate::layout::Rect>) {
        let anchor = anchor.map(|mut anchor| {
            anchor.x += (anchor.w - ADD_MENU_WIDTH) / 2.;
            anchor.w = ADD_MENU_WIDTH;
            anchor
        });
        self.open_field_menu(
            None,
            choices,
            anchor,
            Vec::new(),
            None,
            None,
            "Search…",
            None,
            true,
        );
    }
    fn open_field_menu(
        &mut self,
        owner: Option<Retained<NSWindow>>,
        choices: Vec<Choice>,
        anchor: Option<crate::layout::Rect>,
        other_triggers: Vec<crate::layout::Rect>,
        page: Option<usize>,
        dismiss: Option<String>,
        placeholder: &str,
        composer: Option<(ComposerPicker, bool)>,
        grouped: bool,
    ) {
        if self.palette.borrow().model.open {
            self.palette.borrow_mut().hide();
        }
        let owner = owner.unwrap_or_else(|| self.window.clone());
        let h = owner
            .contentView()
            .map_or(0., |content| content.bounds().size.height);
        let trigger = anchor.map(|r| rect(r, h));
        if self.fields.borrow().model.open {
            let mut menu = self.fields.borrow_mut();
            let same_trigger = trigger.is_some()
                && menu.trigger == trigger
                && owner.windowNumber() == menu.parent.windowNumber();
            if !menu_input::opens_after_activation(same_trigger) {
                // The owner is waiting on the activation that closes this menu.
                menu.dismiss = dismiss;
                menu.hide();
                return;
            }
            menu.dismiss(false);
        }
        let anchor = trigger.map(|r| owner.convertRectToScreen(r));
        let mut p = self.fields.borrow_mut();
        p.trigger = trigger;
        p.other_triggers = other_triggers.into_iter().map(|r| rect(r, h)).collect();
        p.parent = owner;
        p.model.choices = choices;
        p.model.grouped = grouped;
        (p.anchor, p.model.page, p.dismiss) = (anchor, page, dismiss);
        p.configure_field(composer);
        p.search
            .setPlaceholderString(Some(&NSString::from_str(placeholder)));
        p.toggle();
    }
    pub fn set_model_picker_profile(&mut self, profile: &Path) {
        self.fields.borrow_mut().provider_state = Some(profile.join("agent-model-sections.json"));
    }
    /// Replaces the open field menu's rows in place (after a row that
    /// stays was chosen): no closing and reopening, the query kept. `false`
    /// when no menu is open any more.
    pub fn update_menu(
        &mut self,
        choices: Vec<Choice>,
        search: Option<bool>,
        dismiss: Option<String>,
    ) -> bool {
        let mut p = self.fields.borrow_mut();
        if !p.model.open {
            return false;
        }
        if let Some(searchable) = search
            && p.composer.is_some()
            && p.searchable != searchable
        {
            p.set_searchable(searchable);
            p.search.setStringValue(&NSString::from_str(""));
            p.focus_search();
        }
        if dismiss.is_some() {
            p.dismiss = dismiss;
        }
        p.model.replace_choices(choices);
        let query = p.search.stringValue().to_string();
        p.model.search(query);
        p.refresh();
        if p.composer.is_some() {
            p.reveal_checked();
            p.place_at_composer();
        }
        true
    }
    pub fn system(&self, name: &str) -> bool {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        match name {
            "quit" => app.terminate(None),
            "closeWindow" | "closeTab" => request_close(&self.window),
            "syncTabs" => self.sync_tabs(),
            "nextTab" => select_tab(&self.window, 1),
            "previousTab" => select_tab(&self.window, -1),
            "moveTabToNewWindow" => detach_tab(&self.window),
            "mergeAllWindows" => merge_all_windows(Some(&self.window)),
            "blurField" => {
                let Some(editor) = self
                    .window
                    .firstResponder()
                    .filter(|r| unsafe { msg_send![&**r,isKindOfClass:NSTextView::class()] })
                else {
                    return false;
                };
                // A search field hears the key itself: it tells its view
                // (which clears the search or closes the field), then gives
                // the keyboard back. Any other field just gives it back.
                let search = unsafe {
                    let delegate: *mut AnyObject = msg_send![&*editor, delegate];
                    let is = |class: &objc2::runtime::AnyClass| -> bool {
                        !delegate.is_null() && msg_send![delegate, isKindOfClass: class]
                    };
                    // One of our own fields that asked for Escape to cancel
                    // (a drawn search pill) hears it the same way.
                    is(NSSearchField::class())
                        || (is(NSControl::class()) && {
                            let tag: isize = msg_send![delegate, tag];
                            tag == gpui_macos::native_text::ESCAPE_CANCELS
                        })
                };
                if search {
                    unsafe {
                        let _: () =
                            msg_send![&*editor, doCommandBySelector: sel!(cancelOperation:)];
                    }
                } else {
                    self.window.makeFirstResponder(Some(&self.gpui));
                }
            }
            name if name.starts_with("context") => {
                // The field being edited may sit in another window (the
                // command palette, a popup): the key window's responder decides.
                let responder = app
                    .keyWindow()
                    .and_then(|w| w.firstResponder())
                    .or_else(|| self.window.firstResponder());
                if !responder.as_ref().is_some_and(|r| {
                    menu::owns_text_edit(
                        unsafe { msg_send![&**r,isKindOfClass:NSTextView::class()] },
                        &r.class().name().to_string_lossy(),
                    )
                }) {
                    return false;
                }
                if responder.as_ref().is_some_and(|r| composer_passes(r, name)) {
                    return false;
                }
                let selector = match name {
                    "contextUndo" => sel!(undo:),
                    "contextRedo" => sel!(redo:),
                    "contextCut" => sel!(cut:),
                    "contextCopy" => sel!(copy:),
                    "contextPaste" => sel!(paste:),
                    "contextSelectAll" => sel!(selectAll:),
                    _ => return false,
                };
                return unsafe { app.sendAction_to_from(selector, None, None) };
            }
            _ => return false,
        };
        true
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        for observer in &self.window_observers {
            unsafe {
                objc2_foundation::NSNotificationCenter::defaultCenter()
                    .removeObserver(&*(Retained::as_ptr(observer) as *const AnyObject));
            }
        }
        if let Some(observer) = &self.observer {
            unsafe {
                NSWorkspace::sharedWorkspace()
                    .notificationCenter()
                    .removeObserver(&*(Retained::as_ptr(observer) as *const AnyObject));
            }
        }
        if let Some(m) = &self.monitor {
            unsafe {
                NSEvent::removeMonitor(m);
            }
        }
        ROUTES.with(|r| {
            r.borrow_mut().remove(&self.window.windowNumber());
        });
        MENU_STATES.with(|m| m.borrow_mut().remove(&self.window.windowNumber()));
        sync_context_menus();
        HOSTS.with(|h| h.borrow_mut().remove(&self.window.windowNumber()));
        WINDOW_IDS.with(|m| m.borrow_mut().remove(&self.window.windowNumber()));
        self.registration.take();
        self.viewer.removeFromSuperview();
    }
}
/// A key the focused control takes itself, ahead of the shortcut queue
/// (Return, Space and the arrows under keyboard navigation; Return and the
/// arrows on a clicked control or a divider). Never
/// while text is being edited: there every key waits its turn in the queue,
/// so a Space typed fast never overtakes the letters before it.
fn passes_straight(
    chord: &str,
    editing_text: bool,
    control_focus: bool,
    keyboard_navigated: bool,
    splitter_focus: bool,
    control: bool,
) -> bool {
    if editing_text {
        return false;
    }
    let control_key = matches!(chord, "enter" | "space" | "up" | "down" | "left" | "right");
    // A control the keyboard moved to (Tab) presses with Space; one a
    // click left focused (in the viewer, on a layer) keeps Return and the
    // arrows and leaves Space to Play.
    control_focus && (keyboard_navigated && control_key || control_keeps(chord))
        // A control a click left the keyboard with keeps Return and the
        // arrows; Space plays (`control_keeps`).
        || control && control_keeps(chord)
        || splitter_focus && matches!(chord, "up" | "down" | "left" | "right" | "enter")
}

fn chord(e: &NSEvent) -> String {
    let flags = e.modifierFlags();
    let mut s = String::new();
    for (flag, name) in [
        (NSEventModifierFlags::Command, "cmd+"),
        (NSEventModifierFlags::Control, "ctrl+"),
        (NSEventModifierFlags::Option, "alt+"),
        (NSEventModifierFlags::Shift, "shift+"),
    ] {
        if flags.contains(flag) {
            s.push_str(name);
        }
    }
    let key = match e.keyCode() {
        36 | 76 => "enter".into(),
        48 => "tab".into(),
        49 => "space".into(),
        51 => "backspace".into(),
        53 => "escape".into(),
        115 => "home".into(),
        119 => "end".into(),
        116 => "pageup".into(),
        121 => "pagedown".into(),
        117 => "delete".into(),
        123 => "left".into(),
        124 => "right".into(),
        125 => "down".into(),
        126 => "up".into(),
        // The keypad names its own keys (Blender's numpad views), so the
        // number row stays free for its own bindings.
        82 => "numpad0".into(),
        83 => "numpad1".into(),
        84 => "numpad2".into(),
        85 => "numpad3".into(),
        86 => "numpad4".into(),
        87 => "numpad5".into(),
        88 => "numpad6".into(),
        89 => "numpad7".into(),
        91 => "numpad8".into(),
        92 => "numpad9".into(),
        65 => "numpad.".into(),
        69 => "numpad+".into(),
        78 => "numpad-".into(),
        _ => e
            .charactersIgnoringModifiers()
            .map(|s| s.to_string().to_lowercase())
            .unwrap_or_default(),
    };
    let key = crate::keyboard::physical_fallback(
        key,
        e.keyCode(),
        flags.contains(NSEventModifierFlags::Shift),
    );
    s.push_str(&key);
    s
}

thread_local! {
    /// PopupWindow pointers that decline key focus (flyouts) and their weak
    /// Popup owners. Stored outside objc2 ivars because AppKit invokes
    /// `canBecomeKeyWindow` and `resignKeyWindow` during
    /// `super::initWithContentRect:...` and `[super dealloc]` when ivars are
    /// not yet (or no longer) initialized.
    static POPUP_NON_KEY: RefCell<std::collections::HashSet<usize>> = RefCell::default();
    static POPUP_OWNERS: RefCell<HashMap<usize, std::rc::Weak<RefCell<Popup>>>> = RefCell::default();
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellPopupWindow"]
    #[ivars = PopupWindowState]
    struct PopupWindow;
    impl PopupWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_key(&self) -> bool {
            let ptr = self as *const Self as usize;
            !POPUP_NON_KEY.with(|set| set.borrow().contains(&ptr))
        }
        #[unsafe(method(canBecomeMainWindow))]
        fn can_main(&self) -> bool { false }
        #[unsafe(method(resignKeyWindow))]
        fn resign_key(&self) {
            unsafe { let _: () = msg_send![super(self), resignKeyWindow]; }
            let ptr = self as *const Self as usize;
            let owner = POPUP_OWNERS.with(|map| map.borrow().get(&ptr).and_then(|w| w.upgrade()));
            if let Some(popup) = owner
                && let Ok(mut popup) = popup.try_borrow_mut()
                && popup.model.grouped && popup.model.open
            {
                popup.dismiss(false);
            }
        }
    }
);
impl PopupWindow {
    fn set_accepts_keys(&self, accepts: bool) {
        let ptr = self as *const Self as usize;
        self.ivars().ptr.set(ptr);
        POPUP_NON_KEY.with(|set| {
            if accepts {
                set.borrow_mut().remove(&ptr);
            } else {
                set.borrow_mut().insert(ptr);
            }
        });
    }
    fn set_owner(&self, owner: std::rc::Weak<RefCell<Popup>>) {
        let ptr = self as *const Self as usize;
        self.ivars().ptr.set(ptr);
        POPUP_OWNERS.with(|map| {
            map.borrow_mut().insert(ptr, owner);
        });
    }
}
struct PopupWindowState {
    ptr: Cell<usize>,
}
impl Drop for PopupWindowState {
    fn drop(&mut self) {
        let ptr = self.ptr.get();
        if ptr != 0 {
            POPUP_NON_KEY.with(|set| {
                set.borrow_mut().remove(&ptr);
            });
            POPUP_OWNERS.with(|map| {
                map.borrow_mut().remove(&ptr);
            });
        }
    }
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellPopupTarget"]
    #[ivars = std::rc::Weak<RefCell<Popup>>]
    struct PopupTarget;
    unsafe impl NSObjectProtocol for PopupTarget {}
    unsafe impl NSControlTextEditingDelegate for PopupTarget {
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _: &objc2_foundation::NSNotification) {
            if let Some(p) = self.ivars().upgrade()
                && let Ok(mut p) = p.try_borrow_mut()
            {
                p.searched();
            }
        }
        #[unsafe(method(controlTextDidBeginEditing:))]
        fn began(&self, _: &objc2_foundation::NSNotification) {
            if let Some(p) = self.ivars().upgrade()
                && let Ok(p) = p.try_borrow()
            {
                p.color_search_caret();
            }
        }
    }
    unsafe impl NSTextFieldDelegate for PopupTarget {}
    impl PopupTarget {
        #[unsafe(method(searched:))]
        fn searched(&self, _: &NSControl) {
            if let Some(p) = self.ivars().upgrade()
                && let Ok(mut p) = p.try_borrow_mut()
            {
                p.searched();
            }
        }
        #[unsafe(method(clearSearch:))]
        fn clear_search(&self, _: &NSControl) {
            if let Some(p) = self.ivars().upgrade() {
                let mut p = p.borrow_mut();
                p.clear_search();
            }
        }
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSControl) {
            if let Some(p) = self.ivars().upgrade() {
                let mut p = p.borrow_mut();
                let place = sender.tag() as usize;
                if let Some(parent) = p.flyout_parent.as_ref().and_then(std::rc::Weak::upgrade) {
                    drop(p);
                    let mut parent = parent.borrow_mut();
                    if let Some(&index) = parent.model.submenu_choices().get(place) {
                        parent.pick_choice(index, true);
                    }
                    return;
                }
                let Some(row) = p.rows.get(place).map(|row| row.kind) else { return };
                let index = match row {
                    PickerRow::Category(_) => {
                        p.model.enter_category(place);
                        p.row_focus = false;
                        p.focus_search();
                        p.light(false);
                        p.sync_flyout();
                        return;
                    }
                    PickerRow::Provider(index) => {
                        if let Some((provider, expanded)) = p.model.toggle_provider(index, None) {
                            p.row_focus = true;
                            p.provider_changed(&provider, expanded);
                        }
                        return;
                    }
                    PickerRow::Choice(index) => index,
                };
                p.pick_choice(index, false);
            }
        }
        #[unsafe(method(pickAction:))]
        fn pick_action(&self, sender: &NSControl) {
            if let Some(p) = self.ivars().upgrade() {
                let mut p = p.borrow_mut();
                let place = sender.tag() as usize;
                let cmd = p.rows.get(place).and_then(|row| match row.kind {
                    PickerRow::Choice(index) => {
                        p.model.choices.get(index)?.delete_command.clone()
                    }
                    _ => None,
                });
                if let Some(cmd) = cmd {
                    p.dispatch_choice(&cmd);
                    p.picked = true;
                    p.hide();
                }
            }
        }
    }
);
define_class!(
    /// The rows of a palette or menu: the scrolling list, top row first,
    /// that follows the pointer over them.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellPopupList"]
    #[ivars = RefCell<std::rc::Weak<RefCell<Popup>>>]
    struct PopupList;
    impl PopupList {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            for area in self.trackingAreas().to_vec() {
                self.removeTrackingArea(&area);
            }
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    <NSTrackingArea as objc2::AllocAnyThread>::alloc(),
                    self.bounds(),
                    NSTrackingAreaOptions::MouseMoved
                        | NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::ActiveAlways
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
        }
        // Nothing lights as the menu opens under a resting pointer: only a
        // move does.
        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.point(Some(event));
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.point(None);
        }
        // The rows move under a resting pointer.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            unsafe {
                let _: () = msg_send![super(self), scrollWheel: event];
            }
            self.point(Some(event));
        }
    }
);
impl PopupList {
    fn point(&self, event: Option<&NSEvent>) {
        if let Some(popup) = self.ivars().borrow().upgrade()
            && let Ok(mut popup) = popup.try_borrow_mut()
        {
            let at = event.map(|e| self.convertPoint_fromView(e.locationInWindow(), None));
            if let Some(parent) = popup
                .flyout_parent
                .as_ref()
                .and_then(std::rc::Weak::upgrade)
            {
                let row = popup.row_at(at);
                drop(popup);
                if let Ok(mut parent) = parent.try_borrow_mut()
                    && parent.model.point_submenu(row)
                {
                    parent.sync_flyout();
                }
            } else {
                popup.point(at);
            }
        }
    }
}
define_class!(
    /// Sheet buttons: end the sheet they sit in with OK (Save) or Cancel.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellSheetTarget"]
    struct SheetTarget;
    impl SheetTarget {
        #[unsafe(method(save:))]
        fn save(&self, sender: &NSControl) {
            end_sheet(sender, NSModalResponseOK);
        }
        #[unsafe(method(cancel:))]
        fn cancel(&self, sender: &NSControl) {
            end_sheet(sender, NSModalResponseCancel);
        }
    }
);
fn end_sheet(sender: &NSControl, response: NSModalResponse) {
    if let Some(sheet) = sender.window()
        && let Some(parent) = sheet.sheetParent()
    {
        parent.endSheet_returnCode(&sheet, response);
    }
}
pub struct DefinitionState {
    window: Retained<NSWindow>,
    text: Retained<NSTextView>,
    error: Retained<NSTextField>,
}
define_class!(
    /// The Workspace Definition sheet's buttons. Apply ends the sheet only
    /// when its text is a usable definition.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellDefinitionTarget"]
    #[ivars = DefinitionState]
    pub struct DefinitionTarget;
    impl DefinitionTarget {
        #[unsafe(method(apply:))]
        fn apply(&self, sender: &NSControl) {
            match crate::workspace::check_definition(&self.ivars().text.string().to_string()) {
                Ok(_) => end_sheet(sender, NSModalResponseOK),
                Err(why) => self.ivars().error.setStringValue(&NSString::from_str(&why)),
            }
        }
        #[unsafe(method(cancel:))]
        fn cancel(&self, sender: &NSControl) {
            end_sheet(sender, NSModalResponseCancel);
        }
    }
);
/// S100 Workspace Definition: heading, a monospaced editor, an error line,
/// then Cancel and Apply (the default button).
fn definition_sheet(t: &Tokens, json: &str) -> Retained<DefinitionTarget> {
    let mtm = MainThreadMarker::new().unwrap();
    let (m, ty, c) = (t.metrics, t.typography, &t.colors);
    let pad = (m.inset * 2.) as f64;
    let width = m.sheet_width_wide as f64;
    let inner = width - pad * 2.;
    let heading_h = (ty.heading * ty.dense_leading).ceil() as f64;
    let editor_h = m.palette_height as f64;
    let error_h = (ty.reading * ty.reading_leading * 2.).ceil() as f64;
    let footer_h = (m.control + m.inset * 2.) as f64;
    let height = pad + heading_h + m.gap as f64 + editor_h + m.gap as f64 + error_h + footer_h;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(width, height)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    appearance(&window, t);
    window.setBackgroundColor(Some(&native_color(c.panel)));
    window.setTitle(&NSString::from_str("Workspace Definition"));
    let content = window.contentView().unwrap();
    let mut y = height - pad - heading_h;
    let title = NSTextField::labelWithString(&NSString::from_str("Workspace Definition"), mtm);
    title.setFont(Some(&NSFont::systemFontOfSize_weight(
        ty.heading as f64,
        unsafe { NSFontWeightSemibold },
    )));
    title.setTextColor(Some(&native_color(c.text)));
    title.setFrame(NSRect::new(
        NSPoint::new(pad, y),
        NSSize::new(inner, heading_h),
    ));
    content.addSubview(&title);
    y -= m.gap as f64 + editor_h;
    let frame = NSRect::new(NSPoint::new(pad, y), NSSize::new(inner, editor_h));
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
    scroll.setHasVerticalScroller(true);
    scroll.setBorderType(NSBorderType::NoBorder);
    scroll.setDrawsBackground(true);
    scroll.setBackgroundColor(&native_color(c.field));
    scroll.setWantsLayer(true);
    if let Some(layer) = scroll.layer() {
        layer.setCornerRadius(m.control_radius as f64);
        layer.setMasksToBounds(true);
    }
    let text = NSTextView::initWithFrame(
        NSTextView::alloc(mtm),
        NSRect::new(NSPoint::ZERO, NSSize::new(inner, editor_h)),
    );
    text.setRichText(false);
    text.setDrawsBackground(false);
    text.setVerticallyResizable(true);
    text.setHorizontallyResizable(false);
    text.setAutomaticQuoteSubstitutionEnabled(false);
    text.setAutomaticDashSubstitutionEnabled(false);
    text.setAutomaticTextReplacementEnabled(false);
    text.setAutomaticSpellingCorrectionEnabled(false);
    text.setContinuousSpellCheckingEnabled(false);
    text.setTextContainerInset(NSSize::new(m.text_padding as f64, m.text_padding as f64));
    text.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        ty.body as f64,
        unsafe { NSFontWeightRegular },
    )));
    text.setTextColor(Some(&native_color(c.text)));
    text.setString(&NSString::from_str(json));
    text.setAccessibilityLabel(Some(&NSString::from_str("Workspace definition")));
    scroll.setDocumentView(Some(&text));
    content.addSubview(&scroll);
    y -= m.gap as f64 + error_h;
    let error = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    error.setFont(Some(&NSFont::systemFontOfSize(ty.reading as f64)));
    error.setTextColor(Some(&native_color(c.danger)));
    error.setFrame(NSRect::new(
        NSPoint::new(pad, y),
        NSSize::new(inner, error_h),
    ));
    content.addSubview(&error);
    let line = NSBox::initWithFrame(
        NSBox::alloc(mtm),
        NSRect::new(
            NSPoint::new(0., footer_h),
            NSSize::new(width, m.border as f64),
        ),
    );
    line.setBoxType(NSBoxType::Custom);
    line.setBorderWidth(0.);
    line.setFillColor(&native_color(c.separator));
    content.addSubview(&line);
    let target: Retained<DefinitionTarget> = unsafe {
        msg_send![
            super(DefinitionTarget::alloc(mtm).set_ivars(DefinitionState {
                window: window.clone(),
                text: text.clone(),
                error,
            })),
            init
        ]
    };
    let button = |title: &str, action: objc2::runtime::Sel, key: &str| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(&target),
                Some(action),
                mtm,
            )
        };
        b.setKeyEquivalent(&NSString::from_str(key));
        b.setControlSize(NSControlSize::Large);
        b
    };
    // Return types a newline in the editor; ⌘Return applies.
    let apply = button("Apply", sel!(apply:), "\r");
    apply.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    apply.setBezelColor(Some(&native_color(c.accent)));
    let cancel = button("Cancel", sel!(cancel:), "\u{1b}");
    let bw = (m.control * 3.) as f64;
    let by = (footer_h - m.control as f64) / 2.;
    apply.setFrame(NSRect::new(
        NSPoint::new(width - pad - bw, by),
        NSSize::new(bw, m.control as f64),
    ));
    cancel.setFrame(NSRect::new(
        NSPoint::new(width - pad - bw * 2. - m.inset as f64, by),
        NSSize::new(bw, m.control as f64),
    ));
    content.addSubview(&cancel);
    content.addSubview(&apply);
    target
}
/// A sheet window and the controls the completion handler reads.
pub struct Sheet {
    pub window: Retained<NSWindow>,
    pub field: Retained<NSTextField>,
    cancel: Retained<NSButton>,
    save: Retained<NSButton>,
    _target: Retained<SheetTarget>,
}
/// The Save Workspace sheet (language §9 sheets): `heading` title, one
/// `reading` sentence, a labelled name field, then Cancel and the accent
/// default button named for the action. Content sits on the panel material.
pub fn workspace_sheet(t: &Tokens, placeholder: &str) -> Sheet {
    let mtm = MainThreadMarker::new().unwrap();
    let (m, ty, c) = (t.metrics, t.typography, &t.colors);
    let pad = (m.inset * 2.) as f64;
    let width = m.sheet_width as f64;
    let inner = width - pad * 2.;
    let heading_h = (ty.heading * ty.dense_leading).ceil() as f64;
    let reading_h = (ty.reading * ty.reading_leading * 2.).ceil() as f64;
    let row_h = (m.control + m.gap) as f64;
    let footer_h = (m.control + m.inset * 2.) as f64;
    let body_h = pad + heading_h + m.gap as f64 + reading_h + m.inset as f64 + row_h + pad;
    let height = body_h + footer_h;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(width, height)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    appearance(&window, t);
    window.setBackgroundColor(Some(&native_color(c.panel)));
    window.setTitle(&NSString::from_str("Save Workspace"));
    let content = window.contentView().unwrap();
    // Top-down layout in AppKit's bottom-up coordinates.
    let mut y = height - pad;
    let label = |text: &str, size: f32, weight: f64, color: u32| {
        let l = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
        l.setFont(Some(&NSFont::systemFontOfSize_weight(size as f64, weight)));
        l.setTextColor(Some(&native_color(color)));
        l
    };
    let title = label(
        "Save Workspace",
        ty.heading,
        unsafe { NSFontWeightSemibold },
        c.text,
    );
    y -= heading_h;
    title.setFrame(NSRect::new(
        NSPoint::new(pad, y),
        NSSize::new(inner, heading_h),
    ));
    content.addSubview(&title);
    y -= m.gap as f64 + reading_h;
    let reading = label(
        "Saved workspaces are available in every project from Window ▸ Workspace.",
        ty.reading,
        unsafe { NSFontWeightRegular },
        c.secondary,
    );
    reading.setFrame(NSRect::new(
        NSPoint::new(pad, y),
        NSSize::new(inner, reading_h),
    ));
    content.addSubview(&reading);
    y -= m.inset as f64 + row_h;
    let name = label(
        "Name",
        ty.reading,
        unsafe { NSFontWeightRegular },
        c.secondary,
    );
    let text_h = (ty.reading * ty.dense_leading).ceil() as f64;
    name.setFrame(NSRect::new(
        NSPoint::new(pad, y + (row_h - text_h) / 2.),
        NSSize::new(inner / 3., text_h),
    ));
    content.addSubview(&name);
    let field_w = inner * 2. / 3.;
    let field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        NSRect::new(
            NSPoint::new(pad + inner - field_w, y + (row_h - m.control as f64) / 2.),
            NSSize::new(field_w, m.control as f64),
        ),
    );
    field.setFont(Some(&NSFont::systemFontOfSize(ty.reading as f64)));
    field.setPlaceholderString(Some(&NSString::from_str(placeholder)));
    field.setAccessibilityLabel(Some(&NSString::from_str("Workspace Name")));
    content.addSubview(&field);
    // Footer: a separator, then Cancel and Save trailing.
    let line = NSBox::initWithFrame(
        NSBox::alloc(mtm),
        NSRect::new(
            NSPoint::new(0., footer_h),
            NSSize::new(width, m.border as f64),
        ),
    );
    line.setBoxType(NSBoxType::Custom);
    line.setBorderWidth(0.);
    line.setFillColor(&native_color(c.separator));
    content.addSubview(&line);
    let target: Retained<SheetTarget> = unsafe { msg_send![SheetTarget::alloc(mtm), init] };
    let button = |title: &str, action: objc2::runtime::Sel, key: &str| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(&target),
                Some(action),
                mtm,
            )
        };
        b.setKeyEquivalent(&NSString::from_str(key));
        b.setControlSize(NSControlSize::Large);
        b
    };
    let save = button("Save", sel!(save:), "\r");
    // The accent default button (AccentColor tints it; set explicitly for
    // unbundled dev runs).
    save.setBezelColor(Some(&native_color(c.accent)));
    let cancel = button("Cancel", sel!(cancel:), "\u{1b}");
    let bw = (m.control * 3.) as f64;
    let by = (footer_h - m.control as f64) / 2.;
    save.setFrame(NSRect::new(
        NSPoint::new(width - pad - bw, by),
        NSSize::new(bw, m.control as f64),
    ));
    cancel.setFrame(NSRect::new(
        NSPoint::new(width - pad - bw * 2. - m.inset as f64, by),
        NSSize::new(bw, m.control as f64),
    ));
    content.addSubview(&cancel);
    content.addSubview(&save);
    unsafe {
        field.setNextKeyView(Some(&cancel));
        cancel.setNextKeyView(Some(&save));
        save.setNextKeyView(Some(&field));
    }
    window.setAutorecalculatesKeyViewLoop(false);
    window.setInitialFirstResponder(Some(&field));
    Sheet {
        window,
        field,
        cancel,
        save,
        _target: target,
    }
}
impl Sheet {
    fn tab(&self, reverse: bool) {
        let responder = self.window.firstResponder();
        let current = if responder
            .as_ref()
            .is_some_and(|r| std::ptr::eq(&**r, &*self.cancel as *const _ as *const NSResponder))
        {
            1
        } else if responder
            .as_ref()
            .is_some_and(|r| std::ptr::eq(&**r, &*self.save as *const _ as *const NSResponder))
        {
            2
        } else {
            0
        };
        let next = (current + if reverse { 2 } else { 1 }) % 3;
        let view: &NSView = match next {
            1 => &self.cancel,
            2 => &self.save,
            _ => &self.field,
        };
        self.window.makeFirstResponder(Some(view));
    }
}
/// One row of a palette or menu: its place in the filtered list, its frame
/// in the list and the control that takes its press.
struct PopupRow {
    place: usize,
    kind: PickerRow,
    rect: NSRect,
    button: Retained<NSButton>,
    delete_button: Option<Retained<NSButton>>,
}
/// The shape a palette or menu is built on. Rows stand `inset` inside the
/// surface, so a row's corner is the surface's less that inset.
#[derive(Clone, Copy)]
struct PopupShape {
    radius: f32,
    inset: f32,
    row: f32,
    heading: f32,
}
fn popup_shape(t: &Tokens, surface: Surface) -> PopupShape {
    if surface == Surface::Palette {
        PopupShape {
            radius: spotlight::RADIUS,
            inset: spotlight::ROW_INSET,
            row: 34.,
            heading: 28.,
        }
    } else {
        PopupShape {
            radius: t.radius.lg,
            inset: t.space.sm,
            row: t.metrics.row,
            heading: t.metrics.row - t.space.xs,
        }
    }
}
#[test]
fn palette_rows_are_concentric_with_the_palette() {
    let t = Tokens::new(Scheme::Dark, Accessibility::default());
    let shape = popup_shape(&t, Surface::Palette);
    assert_eq!(
        spotlight::ROW_RADIUS,
        t.radius.nested(shape.radius, shape.inset)
    );
}

fn rounded_popup_layer(view: &NSView, radius: f64) -> Retained<objc2_quartz_core::CALayer> {
    view.setWantsLayer(true);
    let layer = view.layer().expect("layer-backed popup view");
    layer.setCornerRadius(radius);
    layer.setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    layer.setMasksToBounds(true);
    layer
}

const POPUP_SHADOW_PAD: f64 = 52.;
const ADD_MENU_WIDTH: f32 = 228.;

fn popup_card_size(frame: NSSize, pad: f64) -> NSSize {
    NSSize::new(frame.width - 2. * pad, frame.height - 2. * pad)
}

fn popup_shadow_path(host: &NSView, size: NSSize, radius: f64) {
    use objc2_app_kit::NSBezierPath;

    // Match the continuous corner's long shoulder. Two mirrored cubics per
    // corner meet diagonally and join the straight edges with zero curvature.
    let reach = (1.5 * radius).min(0.5 * size.width.min(size.height));
    let path = NSBezierPath::bezierPath();
    for (i, (x, y, sx, sy)) in [
        (0., 0., 1., 1.),
        (size.width, 0., -1., 1.),
        (size.width, size.height, -1., -1.),
        (0., size.height, 1., -1.),
    ]
    .into_iter()
    .enumerate()
    {
        let point = |u, v| {
            let (u, v) = if i % 2 == 0 { (u, v) } else { (v, u) };
            NSPoint::new(x + sx * u * reach, y + sy * v * reach)
        };
        if i == 0 {
            path.moveToPoint(point(0., 1.));
        } else {
            path.lineToPoint(point(0., 1.));
        }
        path.curveToPoint_controlPoint1_controlPoint2(
            point(0.19, 0.19), point(0., 0.60), point(0., 0.38),
        );
        path.curveToPoint_controlPoint1_controlPoint2(
            point(1., 0.), point(0.38, 0.), point(0.60, 0.),
        );
    }
    path.closePath();
    if let Some(layer) = host.layer() {
        layer.setShadowPath(Some(&path.CGPath()));
    }
}

fn popup_content_view(
    mtm: MainThreadMarker,
    size: NSSize,
    t: &Tokens,
    surface: Surface,
    opacity: f32,
    pad: f64,
) -> (Retained<NSView>, Retained<NSView>, Retained<NSView>) {
    popup_content_view_with_controls(
        mtm,
        size,
        t,
        surface,
        opacity,
        pad,
        &ControlStyleRegistry::default(),
    )
}

fn popup_content_view_with_controls(
    mtm: MainThreadMarker,
    size: NSSize,
    t: &Tokens,
    surface: Surface,
    opacity: f32,
    pad: f64,
    controls: &ControlStyleRegistry,
) -> (Retained<NSView>, Retained<NSView>, Retained<NSView>) {
    let (class, surface_name, glass_id) = surface_glass_meta(surface);
    let resolved = controls.resolve(t, class, surface_name, glass_id);
    let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, size));
    root.setWantsLayer(true);
    let layer = root.layer().unwrap();
    layer.setBackgroundColor(None);
    layer.setOpacity(opacity);

    let size = popup_card_size(size, pad);
    let host = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(pad, pad), size),
    );
    let sizing = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    host.setAutoresizingMask(sizing);
    root.addSubview(&host);
    host.setWantsLayer(true);
    let layer = host.layer().unwrap();
    layer.setMasksToBounds(false);
    layer.setShadowColor(Some(&NSColor::blackColor().CGColor()));
    layer.setShadowOpacity(if pad == 0. || (resolved.has_override && resolved.shadow == Some(false)) {
        0.
    } else if t.scheme == Scheme::Dark {
        0.42
    } else {
        0.22
    });
    layer.setShadowRadius(20.);
    layer.setShadowOffset(NSSize::new(0., -8.));

    let frame = NSRect::new(NSPoint::ZERO, size);
    let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
    let radius = if resolved.has_override {
        f64::from(resolved.radius)
    } else {
        f64::from(popup_shape(t, surface).radius)
    };
    popup_shadow_path(&host, size, radius);
    rounded_popup_layer(&container, radius).setBackgroundColor(None);
    container.setAutoresizingMask(sizing);
    host.addSubview(&container);

    let material = popup_material_with_controls(mtm, frame, t, surface, controls, glass_id);
    material.setAutoresizingMask(sizing);
    container.addSubview(&material);
    (root, host, contents(&material))
}

/// The surface of a palette or menu, in the menu's own corner: glass where
/// the system has it, with the floating colour laid under the rows
/// (`translucency.glass_menu`). Glass alone takes its value from what is
/// behind it, and a tint does not hold it: over a dark viewer in the light
/// appearance the rows would be dark ink on dark glass.
fn popup_material(
    mtm: MainThreadMarker,
    frame: NSRect,
    t: &Tokens,
    surface: Surface,
) -> Retained<NSView> {
    popup_material_with_controls(
        mtm,
        frame,
        t,
        surface,
        &ControlStyleRegistry::default(),
        "",
    )
}

fn popup_material_with_controls(
    mtm: MainThreadMarker,
    frame: NSRect,
    t: &Tokens,
    surface: Surface,
    controls: &ControlStyleRegistry,
    id: &str,
) -> Retained<NSView> {
    let (class, surface_name, fallback_id) = surface_glass_meta(surface);
    let effective_id = if id.is_empty() { fallback_id } else { id };
    let resolved = controls.resolve(t, class, surface_name, effective_id);
    let view = material_with_controls(mtm, frame, t, surface, controls, effective_id);
    let radius = if resolved.has_override {
        f64::from(resolved.radius)
    } else {
        popup_shape(t, surface).radius as f64
    };
    if let Some(effect) = view.downcast_ref::<NSVisualEffectView>() {
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        rounded_popup_layer(effect, radius);
    } else if let Some(solid) = view.downcast_ref::<NSBox>() {
        if !resolved.has_override && surface == Surface::Palette {
            solid.setCornerRadius(0.);
            solid.setBorderWidth(0.);
        } else {
            solid.setCornerRadius(radius);
        }
    } else if let Some(glass) = view.downcast_ref::<NSGlassEffectView>() {
        glass.setCornerRadius(radius);
        let under = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::new(NSPoint::ZERO, frame.size));
        under.setBoxType(NSBoxType::Custom);
        under.setBorderWidth(0.);
        under.setCornerRadius(0.);
        let under_rgb = resolved
            .glass_tint
            .filter(|_| resolved.has_override)
            .unwrap_or(t.colors.floating);
        let under_alpha = resolved
            .glass_opacity
            .filter(|_| resolved.has_override)
            .unwrap_or(t.translucency.glass_menu);
        under.setFillColor(&native_color(under_rgb).colorWithAlphaComponent(f64::from(under_alpha)));
        under.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        contents(&view).addSubview(&under);
    }
    view
}
/// The lit row: the ink as a wash, so it reads on glass over any content.
fn popup_highlight(t: &Tokens) -> Retained<NSColor> {
    native_color(t.colors.text).colorWithAlphaComponent(t.translucency.selected as f64)
}
fn popup_controls(
    mtm: MainThreadMarker,
    body: &NSView,
    t: &Tokens,
    placeholder: &str,
    surface: Surface,
) -> (
    Retained<NSTextField>,
    Retained<NSScrollView>,
    Retained<PopupList>,
) {
    let search = if surface == Surface::Palette {
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), NSRect::ZERO);
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setEditable(true);
        field.setSelectable(true);
        if let Some(cell) = field.cell() {
            cell.setUsesSingleLineMode(true);
            cell.setScrollable(true);
        }
        field
    } else {
        let field = NSSearchField::initWithFrame(NSSearchField::alloc(mtm), NSRect::ZERO);
        field.setControlSize(NSControlSize::Large);
        Retained::into_super(field)
    };
    search.setPlaceholderString(Some(&NSString::from_str(placeholder)));
    style_popup_search(&search, t, surface);
    search.setFocusRingType(NSFocusRingType::None);
    search.setAccessibilityLabel(Some(&NSString::from_str("Search")));
    body.addSubview(&search);
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), NSRect::ZERO);
    scroll.setDrawsBackground(false);
    scroll.setHasVerticalScroller(true);
    scroll.setScrollerStyle(NSScrollerStyle::Overlay);
    scroll.setAutohidesScrollers(true);
    scroll.setAutomaticallyAdjustsContentInsets(false);
    let list: Retained<PopupList> = unsafe {
        msg_send![super(PopupList::alloc(mtm).set_ivars(RefCell::new(std::rc::Weak::new()))),
            initWithFrame: NSRect::ZERO]
    };
    scroll.setDocumentView(Some(&list));
    body.addSubview(&scroll);
    (search, scroll, list)
}
fn style_popup_search(search: &NSTextField, t: &Tokens, surface: Surface) {
    if surface == Surface::Palette {
        search.setFont(Some(&NSFont::systemFontOfSize(16.)));
        search.setTextColor(Some(&native_color(t.colors.text)));
        search.setPlaceholderAttributedString(Some(&coedit_presence::title(
            "Search commands",
            16.,
            &native_color(t.colors.muted),
        )));
    } else {
        search.setFont(Some(&NSFont::systemFontOfSize(t.typography.title as f64)));
    }
}
/// Switches a popup's `NSSearchField` between the borderless header style used
/// by the Threads picker (where `PopupLayout::rebuild` draws a crisp SF Symbol
/// leading icon aligned with the rows below) and the standard bezeled search
/// field used by other searchable popups.
fn configure_threads_search_field(search: &NSTextField, t: &Tokens, is_threads: bool) {
    // In AppKit, `setBordered(false)` also clears `isBezeled`, so clear
    // bordered first and then restore the rounded search bezel for non-Threads
    // searchable popups (font picker, parts picker, field menu).
    search.setBordered(false);
    search.setBezeled(!is_threads);
    if !is_threads {
        search.setBezelStyle(NSTextFieldBezelStyle::RoundedBezel);
    }
    search.setDrawsBackground(!is_threads);
    search.setFont(Some(&NSFont::systemFontOfSize(if is_threads {
        t.typography.body as f64
    } else {
        t.typography.title as f64
    })));
    search.setTextColor(Some(&native_color(t.colors.text)));
    if let Some(cell) = search
        .cell()
        .and_then(|cell| cell.downcast::<NSSearchFieldCell>().ok())
    {
        if is_threads {
            cell.setSearchButtonCell(None);
            cell.setCancelButtonCell(None);
            cell.setUsesSingleLineMode(true);
            cell.setScrollable(true);
        } else {
            cell.resetSearchButtonCell();
            cell.resetCancelButtonCell();
        }
    }
}

/// The field menu's search placeholder (`fieldMenu`).
const FIELD_PLACEHOLDER: &str = "Search fields";
/// The field menu's own rows (`fieldMenu`).
fn field_choices() -> Vec<Choice> {
    ["Position", "Scale", "Rotation", "Opacity"]
        .iter()
        .map(|n| Choice::new(*n, format!("field:{n}")))
        .collect()
}
fn popup_label(text: &str, size: f32, ink: u32, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(size as f64)));
    label.setTextColor(Some(&native_color(ink)));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    // The row's button speaks for it.
    label.setAccessibilityElement(false);
    label
}
fn popup_description(
    text: &str,
    size: f32,
    ink: u32,
    width: f64,
    mtm: MainThreadMarker,
) -> (Retained<NSTextField>, f64) {
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(size as f64)));
    label.setTextColor(Some(&native_color(ink)));
    label.setAccessibilityElement(false);
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setMaximumNumberOfLines(0);
    label.setPreferredMaxLayoutWidth(width);
    let bounds = NSRect::new(NSPoint::ZERO, NSSize::new(width, 4096.));
    let height = label
        .cell()
        .map_or_else(|| label.fittingSize().height, |cell| cell.cellSizeForBounds(bounds).height);
    (label, height.ceil())
}
/// Development builds: `PM_NATIVE_REVIEW_SLOW=8` runs a menu's motion that
/// many times slower, so a capture can catch it on the way.
fn review_slow() -> f64 {
    static SLOW: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *SLOW.get_or_init(|| {
        std::env::var("PM_NATIVE_REVIEW_SLOW")
            .ok()
            .filter(|_| cfg!(debug_assertions))
            .and_then(|v| v.parse().ok())
            .filter(|v| *v >= 1.)
            .unwrap_or(1.)
    })
}
/// The command palette and the menus a button of ours opens: a search field
/// over quiet rows in sections, on glass. Nothing is lit when it opens; one
/// highlight follows the pointer and the keyboard directly, and leaves with
/// the pointer.
/// What a pop-up does when its window's appearance changes (PM-400): every
/// window's change once rebuilt its palette's and field menu's material and
/// rows, so restoring N windows rebuilt them N times over at launch.
#[derive(Debug, PartialEq)]
enum TokenChange {
    /// The same tokens: nothing.
    Unchanged,
    /// Hidden: built for the new tokens when it next shows.
    Later,
    /// Showing: built now.
    Now,
}
fn token_change(same: bool, stale: bool, open: bool) -> TokenChange {
    if same && !stale {
        TokenChange::Unchanged
    } else if open {
        TokenChange::Now
    } else {
        TokenChange::Later
    }
}
const PALETTE_SEARCH_PAGE: usize = 60;

#[derive(Default)]
struct PopupLayoutCache {
    // Only the command palette reuses row controls. Field menus can have
    // provider disclosures, custom fonts and multiline descriptions.
    labels: HashMap<(u32, u32, Option<isize>), PopupLabelPool>,
    buttons: Vec<PopupButton>,
    line_heights: HashMap<(u32, bool), f64>,
    shortcut_widths: HashMap<String, f64>,
    palette_rows: Vec<spotlight::RowDecoration>,
    badges: Vec<spotlight::Badge>,
    palette_theme: Option<spotlight::RowTheme>,
    mask: Option<(bool, f64, f64)>,
}

#[derive(Default)]
struct PopupLabelPool {
    views: Vec<(Retained<NSTextField>, String)>,
    used: usize,
    visible: usize,
}

struct PopupButtonText {
    label: String,
    identifier: String,
    help: Option<String>,
}

struct PopupButton {
    view: Retained<NSButton>,
    text: PopupButtonText,
}

impl PopupLayoutCache {
    fn clear(&mut self) {
        for pool in self.labels.values() {
            for (view, _) in &pool.views {
                view.removeFromSuperview();
            }
        }
        for button in &self.buttons {
            button.view.removeFromSuperview();
        }
        for row in &self.palette_rows {
            row.remove();
        }
        for badge in &self.badges {
            badge.label.removeFromSuperview();
        }
        *self = Self {
            mask: self.mask,
            ..Self::default()
        };
    }

    fn line_height(&mut self, size: f32, semibold: bool, mtm: MainThreadMarker) -> f64 {
        *self
            .line_heights
            .entry((size.to_bits(), semibold))
            .or_insert_with(|| {
                let sample = popup_label("Ag", size, 0, mtm);
                if semibold {
                    sample.setFont(Some(&NSFont::systemFontOfSize_weight(
                        f64::from(size),
                        unsafe { NSFontWeightSemibold },
                    )));
                }
                sample.fittingSize().height.ceil()
            })
    }
}

fn popup_provider_summary(model: &Picker, chosen: &[PickerRow], index: usize) -> String {
    if !model.provider_expanded(index) {
        return model.provider_summary(index);
    }
    model.provider_summary_with_count(index, || {
        chosen
            .iter()
            .filter(|row| match row {
                PickerRow::Choice(i) => {
                    let choice = &model.choices[*i];
                    choice.provider == model.choices[index].provider && choice.is_provider_model()
                }
                _ => false,
            })
            .count()
    })
}

pub struct Popup {
    window: Retained<PopupWindow>,
    parent: Retained<NSWindow>,
    surface: Surface,
    search: Retained<NSTextField>,
    chrome: Option<spotlight::Chrome>,
    cmd_held: bool,
    scroll: Retained<NSScrollView>,
    list: Retained<PopupList>,
    body: Retained<NSView>,
    shadow_host: Retained<NSView>,
    spring: Option<(std::time::Instant, pm_design::motion::Analytic)>,
    rows: Vec<PopupRow>,
    /// Row decorations that are rebuilt instead of pooled.
    parts: Vec<Retained<NSView>>,
    layout_cache: PopupLayoutCache,
    lit_row_place: Option<usize>,
    /// Command → shortcut glyphs for accessibility help.
    shortcuts: HashMap<String, String>,
    glider: Retained<NSBox>,
    me: std::rc::Weak<RefCell<Popup>>,
    target: Option<Retained<PopupTarget>>,
    model: Picker,
    sender: async_channel::Sender<Command>,
    tokens: Tokens,
    controls: ControlStyleRegistry,
    previous: Option<Retained<NSResponder>>,
    /// Tallest the panel may grow (`palette_height` / `field_menu_height`).
    max_height: f32,
    composer: Option<ComposerPicker>,
    searchable: bool,
    row_focus: bool,
    provider_state: Option<PathBuf>,
    /// The appearance changed while the pop-up was hidden: its material and
    /// rows are built for it when it next shows, not with every window's
    /// appearance change (PM-400).
    stale: bool,
    /// Where a menu a control opened hangs from (screen points: the
    /// control's frame); `None` places it as the palette.
    anchor: Option<NSRect>,
    /// Hit targets in the owner's window coordinates.
    trigger: Option<NSRect>,
    other_triggers: Vec<NSRect>,
    /// The command sent when the menu closes with nothing chosen.
    dismiss: Option<String>,
    picked: bool,
    /// What the rows were last built from: an open over the same rows
    /// reuses them (building 160 palette rows took a frame or more).
    built: Option<u64>,
    /// Last hover command dispatched from a hovered/keyed menu row so leaving
    /// or dismissing the menu can clear the preview (e.g. `partHover:`).
    last_hover_command: Option<String>,
    flyout: Option<Rc<RefCell<Popup>>>,
    flyout_parent: Option<std::rc::Weak<RefCell<Popup>>>,
    flyout_category: Option<usize>,
}
impl Popup {
    fn new(
        parent: &NSWindow,
        t: &Tokens,
        surface: Surface,
        choices: Vec<Choice>,
        sender: async_channel::Sender<Command>,
    ) -> Rc<RefCell<Self>> {
        let mtm = MainThreadMarker::new().unwrap();
        let m = t.metrics;
        let (width, height) = if surface == Surface::Palette {
            (spotlight::WIDTH, m.palette_height)
        } else {
            (m.field_menu_width, m.field_menu_height)
        };
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(width as f64 + 2. * POPUP_SHADOW_PAD, height as f64 + 2. * POPUP_SHADOW_PAD));
        let window: Retained<PopupWindow> = unsafe {
            msg_send![super(PopupWindow::alloc(mtm).set_ivars(PopupWindowState {
                ptr: Cell::new(0),
            })),initWithContentRect:frame,styleMask:NSWindowStyleMask::Borderless,backing:NSBackingStoreType::Buffered,defer:false]
        };
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        // A child of the editor window while shown, never above other apps (P-CHILD).
        gpui_macos::child_window::apply(&window);
        window.setTitle(&NSString::from_str(if surface == Surface::Palette {
            "Command Palette"
        } else {
            "Field Menu"
        }));
        window.setOpaque(false);
        window.setHasShadow(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        appearance(&window, t);
        let (root, shadow_host, body) =
            popup_content_view(mtm, frame.size, t, surface, 0., POPUP_SHADOW_PAD);
        window.setContentView(Some(&root));
        let (search, scroll, list) = popup_controls(
            mtm,
            &body,
            t,
            if surface == Surface::Palette {
                "Search commands"
            } else {
                FIELD_PLACEHOLDER
            },
            surface,
        );
        let chrome = (surface == Surface::Palette)
            .then(|| spotlight::Chrome::new(mtm, &body, t, window.backingScaleFactor().recip()));
        let glider = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
        glider.setBoxType(NSBoxType::Custom);
        glider.setFillColor(&popup_highlight(t));
        glider.setBorderWidth(0.);
        let shape = popup_shape(t, surface);
        glider.setCornerRadius(if surface == Surface::Palette {
            f64::from(spotlight::ROW_RADIUS)
        } else {
            t.radius.nested(shape.radius, shape.inset) as f64
        });
        glider.setAlphaValue(0.);
        list.addSubview(&glider);
        let popup = Rc::new(RefCell::new(Self {
            window,
            parent: unsafe { Retained::retain(parent as *const _ as *mut _).unwrap() },
            surface,
            search,
            chrome,
            cmd_held: false,
            scroll,
            list,
            body,
            shadow_host,
            spring: None,
            rows: vec![],
            parts: vec![],
            layout_cache: PopupLayoutCache::default(),
            lit_row_place: None,
            shortcuts: HashMap::new(),
            glider,
            me: std::rc::Weak::new(),
            target: None,
            model: Picker {
                choices,
                ..Default::default()
            },
            sender,
            tokens: t.clone(),
            controls: ControlStyleRegistry::default(),
            previous: None,
            max_height: height,
            composer: None,
            searchable: true,
            row_focus: false,
            provider_state: None,
            stale: false,
            anchor: None,
            trigger: None,
            other_triggers: Vec::new(),
            dismiss: None,
            picked: false,
            built: None,
            last_hover_command: None,
            flyout: None,
            flyout_parent: None,
            flyout_category: None,
        }));
        let target: Retained<PopupTarget> = unsafe {
            msg_send![
                super(PopupTarget::alloc(mtm).set_ivars(Rc::downgrade(&popup))),
                init
            ]
        };
        unsafe {
            let p = popup.borrow();
            let _: () = msg_send![&*p.search, setDelegate: &*target];
            // The clear button empties the field without an edit.
            p.search.setTarget(Some(&target));
            p.search.setAction(Some(sel!(searched:)));
            if let Some(chrome) = &p.chrome {
                chrome.clear.setTarget(Some(&target));
            }
            *p.list.ivars().borrow_mut() = Rc::downgrade(&popup);
            p.window.set_owner(Rc::downgrade(&popup));
        }
        popup.borrow_mut().me = Rc::downgrade(&popup);
        popup.borrow_mut().target = Some(target);
        // Rows are built when it first opens (`toggle`): each editor window
        // makes two pop-ups, and their rows (160 in the palette, each with
        // its controls) were most of a window's opening, before its first
        // frame (PM-609).
        popup
    }
    fn update_tokens(&mut self, t: &Tokens, surface: Surface) {
        let change = token_change(
            self.tokens == *t && self.surface == surface,
            self.stale,
            self.model.open,
        );
        self.tokens = t.clone();
        self.surface = surface;
        match change {
            TokenChange::Unchanged => {}
            TokenChange::Later => self.stale = true,
            TokenChange::Now => self.restyle(),
        }
    }
    fn update_controls(&mut self, controls: &ControlStyleRegistry) {
        let change = token_change(self.controls == *controls, self.stale, self.model.open);
        self.controls = controls.clone();
        match change {
            TokenChange::Unchanged => {}
            TokenChange::Later => self.stale = true,
            TokenChange::Now => self.restyle(),
        }
    }
    fn set_searchable(&mut self, on: bool) {
        self.searchable = on;
        self.search.setHidden(!on);
    }
    fn focus_search(&self) {
        self.window.makeFirstResponder(if self.searchable { Some(&self.search) } else { None });
        self.color_search_caret();
    }
    fn color_search_caret(&self) {
        if self.surface == Surface::Palette
            && let Some(editor) = self.search.currentEditor()
            && let Some(view) = editor.downcast_ref::<NSTextView>()
        {
            view.setInsertionPointColor(Some(&native_color(self.tokens.colors.accent)));
        }
    }
    fn clear_search(&mut self) {
        self.focus_search();
        if let Some(editor) = self.search.currentEditor() {
            editor.setString(&NSString::from_str(""));
        }
        self.search.setStringValue(&NSString::from_str(""));
        self.searched();
    }
    fn configure_field(&mut self, composer: Option<(ComposerPicker, bool)>) {
        self.composer = composer.map(|(kind, _)| kind);
        self.set_searchable(composer.is_none_or(|(_, on)| on));
        let is_threads = self.composer == Some(ComposerPicker::Threads);
        if self.surface != Surface::Palette {
            configure_threads_search_field(&self.search, &self.tokens, is_threads);
        }
        let owner = self.parent.contentRectForFrameRect(self.parent.frame());
        let interior = composer_picker_interior(crate::layout::Rect {
            w: owner.size.width as f32,
            h: owner.size.height as f32,
            ..Default::default()
        });
        let m = self.tokens.metrics;
        let mut frame = self.window.frame();
        frame.size.width = self.composer.map_or(m.field_menu_width, |kind| {
            kind.width().min(interior.w)
        }) as f64 + 2. * POPUP_SHADOW_PAD;
        if self.model.grouped {
            frame.size.width = f64::from(ADD_MENU_WIDTH) + 2. * POPUP_SHADOW_PAD;
        }
        self.max_height = if let Some(anchor) = self.anchor.filter(|_| self.composer == Some(ComposerPicker::Model)) {
            model_picker_frame(popup_rect(owner), popup_rect(anchor), (0., m.field_menu_height)).h
        } else if let Some(anchor) = self.anchor.filter(|_| is_threads) {
            threads_picker_frame(
                popup_rect(owner),
                popup_rect(anchor),
                (0., m.field_menu_height),
                m.gap,
            )
            .h
        } else if matches!(
            self.composer,
            Some(ComposerPicker::Add | ComposerPicker::Access)
        ) {
            // "+" and Access list described rows: all of them show, up to the
            // window's room, never scrolled past the first row to reach the
            // checked one.
            interior.h
        } else if self.composer.is_some() {
            m.field_menu_height.min(interior.h)
        } else {
            m.field_menu_height
        };
        self.window.setFrame_display(frame, false);
    }
    /// Rebuilds the material and rows for the current tokens.
    fn restyle(&mut self) {
        self.stale = false;
        self.layout_cache.clear();
        let t = &self.tokens.clone();
        let surface = self.surface;
        appearance(&self.window, t);
        let opacity = if self.model.open { 1. } else { 0. };
        let pad = self.shadow_pad();
        let (root, shadow_host, body) = popup_content_view_with_controls(
            self.window.mtm(),
            self.window.frame().size,
            t,
            surface,
            opacity,
            pad,
            &self.controls,
        );
        self.search.removeFromSuperview();
        self.scroll.removeFromSuperview();
        body.addSubview(&self.search);
        body.addSubview(&self.scroll);
        if surface == Surface::Palette {
            style_popup_search(&self.search, t, surface);
            let chrome = spotlight::Chrome::new(
                self.window.mtm(),
                &body,
                t,
                self.window.backingScaleFactor().recip(),
            );
            unsafe {
                chrome
                    .clear
                    .setTarget(self.target.as_deref().map(|target| target as &AnyObject));
            }
            self.chrome = Some(chrome);
            self.color_search_caret();
        }
        let (class, surface_name, glass_id) = surface_glass_meta(surface);
        let resolved = self.controls.resolve(t, class, surface_name, glass_id);
        let glider_fill = resolved
            .selected_fill
            .or(resolved.hover_fill)
            .filter(|_| resolved.has_override)
            .map(native_color)
            .unwrap_or_else(|| popup_highlight(t));
        self.glider.setFillColor(&glider_fill);
        let shape = popup_shape(t, surface);
        self.glider.setCornerRadius(if resolved.has_override && resolved.wants_flat_native_replacement() {
            f64::from(resolved.radius)
        } else if surface == Surface::Palette {
            f64::from(spotlight::ROW_RADIUS)
        } else {
            t.radius.nested(shape.radius, shape.inset) as f64
        });
        self.window.setContentView(Some(&root));
        self.scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        self.window.setHasShadow(pad == 0.);
        self.shadow_host = shadow_host;
        self.body = body;
        self.refresh();
    }
    /// Lays the rows out again for the query: sections under their headings,
    /// the panel as tall as its results (to `max_height`), its top edge kept.
    /// The rows' identity: the choices shown, in order, and the width.
    fn rows_key(&self, chosen: &[PickerRow], unlisted: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for &row in chosen {
            let c = match row {
                PickerRow::Choice(i) => {
                    i.hash(&mut h);
                    &self.model.choices[i]
                }
                PickerRow::Category(i) => {
                    row.hash(&mut h);
                    &self.model.choices[i]
                }
                PickerRow::Provider(i) => {
                    let c = &self.model.choices[i];
                    (
                        i,
                        &c.provider,
                        &c.category,
                        self.model.provider_expanded(i),
                        popup_provider_summary(&self.model, chosen, i),
                    )
                        .hash(&mut h);
                    continue;
                }
            };
            if self.surface == Surface::Palette {
                (&c.label, &c.aliases).hash(&mut h);
            } else {
                c.display_label(&self.model.query).hash(&mut h);
            }
            (
                &c.command,
                &c.category,
                &c.detail,
                c.is_default,
                c.checked,
                &c.font,
                &c.provider,
                c.swatch,
                c.indent,
                c.modified,
                c.menu_icon,
                self.shortcuts.get(&c.command),
            )
                .hash(&mut h);
            (&c.delete_command, c.separator_after).hash(&mut h);
        }
        if self.surface == Surface::Palette {
            self.model.query.hash(&mut h);
        }
        self.model.has_provider_headers().hash(&mut h);
        self.model.grouped.hash(&mut h);
        if self.model.grouped {
            self.model.query.is_empty().hash(&mut h);
        }
        unlisted.hash(&mut h);
        self.model.note().hash(&mut h);
        self.composer.map(|kind| kind as u8).hash(&mut h);
        self.searchable.hash(&mut h);
        self.max_height.to_bits().hash(&mut h);
        self.window.frame().size.width.to_bits().hash(&mut h);
        h.finish()
    }
    /// Builds the rows unless they already show these choices.
    fn refresh_if_changed(&mut self) {
        let (chosen, unlisted) = self.model.rows_and_unlisted();
        let key = self.rows_key(&chosen, unlisted);
        if self.built != Some(key) || self.rows.is_empty() {
            self.layout_rows(false, &chosen, unlisted, key);
        } else if let Some(first) = self.rows.first() {
            // Reopened over the same rows: from the top, as a fresh list.
            let mut rect = first.rect;
            rect.origin.x = 0.;
            rect.size.width = 1.;
            rect.origin.y = 0.;
            self.list.scrollRectToVisible(rect);
        }
    }
    fn refresh(&mut self) {
        self.refresh_rows(false);
    }

    fn refresh_rows(&mut self, animate_height: bool) {
        let (chosen, unlisted) = self.model.rows_and_unlisted();
        let key = self.rows_key(&chosen, unlisted);
        self.layout_rows(animate_height, &chosen, unlisted, key);
    }

    fn layout_rows(
        &mut self,
        animate_height: bool,
        chosen: &[PickerRow],
        unlisted: usize,
        key: u64,
    ) {
        self.built = Some(key);
        self.update_row_selection(None);
        let mut frame = self.window.frame();
        let pad = self.shadow_pad();
        let card = popup_card_size(frame.size, pad);
        let old_search = self.search.frame();
        let old_scroll = self.scroll.frame();
        let height = PopupLayout {
            width: card.width,
            max_height: self.max_height,
            composer: self.composer,
            searchable: self.searchable,
            tokens: &self.tokens,
            surface: self.surface,
            model: &self.model,
            search: &self.search,
            scroll: &self.scroll,
            list: &self.list,
            parts: &mut self.parts,
            rows: &mut self.rows,
            cache: &mut self.layout_cache,
            target: self.target.as_deref(),
            shortcuts: &self.shortcuts,
        }
        .rebuild(chosen, unlisted);
        if let Some(chrome) = &mut self.chrome {
            chrome.layout(
                card.width,
                height,
                self.window.backingScaleFactor().recip(),
            );
            chrome.update(&self.model.query, chosen.len(), unlisted);
        }
        popup_shadow_path(
            &self.shadow_host,
            NSSize::new(card.width, height),
            f64::from(popup_shape(&self.tokens, self.surface).radius),
        );
        if (card.height - height).abs() > 0.5 {
            if self.composer != Some(ComposerPicker::Model) {
                frame.origin.y += card.height - height;
            }
            frame.size.height = height + 2. * pad;
            if animate_height && !self.tokens.accessibility.reduce_motion {
                let search = self.search.frame();
                let scroll = self.scroll.frame();
                self.search.setFrame(old_search);
                self.scroll.setFrame(old_scroll);

                NSAnimationContext::beginGrouping();
                let context = NSAnimationContext::currentContext();
                context.setDuration(0.15);
                let ease_out = CAMediaTimingFunction::functionWithName(unsafe {
                    kCAMediaTimingFunctionEaseOut
                });
                context.setTimingFunction(Some(&ease_out));
                unsafe {
                    let window: Retained<NSWindow> = msg_send![&*self.window, animator];
                    let search_view: Retained<NSView> = msg_send![&*self.search, animator];
                    let scroll_view: Retained<NSView> = msg_send![&*self.scroll, animator];
                    window.setFrame_display(frame, true);
                    search_view.setFrame(search);
                    scroll_view.setFrame(scroll);
                }
                NSAnimationContext::endGrouping();
            } else {
                self.window.setFrame_display(frame, self.model.open);
            }
        }
        self.light(false);
    }
}

#[cfg(test)]
mod popup_corner_tests {
    use super::*;
    use objc2_quartz_core::{CALayer, kCACornerCurveContinuous};

    const OFFSCREEN_CHILD: &str = "PM_SHELL_TEST_POPUP_CORNERS";

    #[test]
    fn popup_corners_are_clipped_offscreen() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env(OFFSCREEN_CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "offscreen popup check exited with {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr),
        );
    }

    // libtest runs tests on worker threads. The child runs the AppKit
    // assertions on its main thread before libtest starts.
    #[used]
    #[unsafe(link_section = "__DATA,__mod_init_func,mod_init_funcs")]
    static OFFSCREEN_ENTRY: extern "C" fn() = {
        extern "C" fn run() {
            if std::env::var_os(OFFSCREEN_CHILD).is_some() {
                let outcome = std::panic::catch_unwind(|| objc2::rc::autoreleasepool(|_| check()));
                std::process::exit(i32::from(outcome.is_err()));
            }
        }
        run
    };

    fn assert_rounded(layer: &CALayer, radius: f64) {
        assert_eq!(layer.cornerRadius(), radius);
        assert!(layer.masksToBounds());
        assert_eq!(&*layer.cornerCurve(), unsafe { kCACornerCurveContinuous });
    }

    fn check() {
        let mtm = MainThreadMarker::new().unwrap();
        let _app = NSApplication::sharedApplication(mtm);
        let parent = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(800., 600.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { parent.setReleasedWhenClosed(false) };
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let solid = Tokens::new(
            Scheme::Dark,
            Accessibility {
                reduce_transparency: true,
                ..Accessibility::default()
            },
        );

        for (surface, radius) in [
            (Surface::Palette, f64::from(spotlight::RADIUS)),
            (Surface::Menu, f64::from(tokens.radius.lg)),
        ] {
            let popup = Popup::new(
                &parent,
                &tokens,
                surface,
                vec![],
                async_channel::unbounded().0,
            );
            let mut popup = popup.borrow_mut();
            let root = popup.window.contentView().unwrap();
            assert_eq!(root.class(), NSView::class());
            assert_eq!(root.layer().unwrap().opacity(), 0.);
            let container = popup.shadow_host.subviews().firstObject().unwrap();
            assert_rounded(&container.layer().unwrap(), radius);
            let material = container.subviews().firstObject().unwrap();
            assert_eq!(material.frame(), container.bounds());
            popup.refresh();
            root.layoutSubtreeIfNeeded();
            assert_eq!(material.frame(), container.bounds());
            assert_eq!(popup.body.frame(), material.bounds());
            if let Some(effect) = material.downcast_ref::<NSVisualEffectView>() {
                assert_eq!(
                    effect.blendingMode(),
                    NSVisualEffectBlendingMode::BehindWindow,
                );
                assert_rounded(&effect.layer().unwrap(), radius);
            } else {
                let glass = material.downcast_ref::<NSGlassEffectView>().unwrap();
                assert_eq!(glass.cornerRadius(), radius);
                let fill = popup.body.subviews().firstObject().unwrap();
                assert_eq!(fill.frame(), popup.body.bounds());
                assert_eq!(fill.downcast_ref::<NSBox>().unwrap().cornerRadius(), 0.);
            }
            if surface == Surface::Palette {
                assert_rounded(&popup.body.layer().unwrap(), radius);
            }

            popup.tokens = solid.clone();
            // Exercise restyling at full opacity while the panel stays hidden.
            popup.model.open = true;
            popup.restyle();
            let root = popup.window.contentView().unwrap();
            assert_eq!(root.class(), NSView::class());
            assert_eq!(root.layer().unwrap().opacity(), 1.);
            assert_eq!(popup.body.frame(), popup.shadow_host.bounds());
            assert_eq!(popup.shadow_host.frame().origin, NSPoint::new(POPUP_SHADOW_PAD, POPUP_SHADOW_PAD));
            assert!(popup.shadow_host.layer().unwrap().shadowPath().is_some());
            let press = |point| {
                let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    NSEventType::LeftMouseDown, point, NSEventModifierFlags::empty(),
                    0., popup.window.windowNumber(), None, 0, 1, 1.,
                ).unwrap();
                popup.press(&event)
            };
            assert!(matches!(press(NSPoint::new(1., POPUP_SHADOW_PAD + 1.)), Press::Outside));
            assert!(matches!(press(NSPoint::new(POPUP_SHADOW_PAD + 1., POPUP_SHADOW_PAD + 1.)), Press::Menu));
            assert!(!popup.window.isVisible());
            assert!(!popup.window.isOpaque());
            assert_eq!(popup.window.backgroundColor().alphaComponent(), 0.);
            assert!(!popup.window.hasShadow());
            if surface == Surface::Palette {
                assert_rounded(&popup.body.layer().unwrap(), radius);
                let bounds = root.bounds();
                let bitmap = root
                    .bitmapImageRepForCachingDisplayInRect(bounds)
                    .unwrap();
                root.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
                let (w, h) = (bitmap.pixelsWide(), bitmap.pixelsHigh());
                let alpha = |x, y| bitmap.colorAtX_y(x, y).unwrap().alphaComponent();
                assert_eq!(alpha(w / 2, h / 2), 1.);
                for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1), (0, h / 2), (w - 1, h / 2)] {
                    assert_eq!(alpha(x, y), 0., "corner pixel ({x}, {y})");
                }
            }
        }

        let (sender, commands) = async_channel::unbounded();
        let add = Popup::new(
            &parent,
            &solid,
            Surface::Menu,
            vec![
                Choice::new("Cube", "new3d:box").within("Mesh"),
                Choice::new("Sphere", "new3d:sphere").within("Mesh"),
                Choice::new("Camera", "new3d:camera").within("Camera"),
            ],
            sender,
        );
        let button = {
            let mut add = add.borrow_mut();
            add.model.grouped = true;
            add.model.open = true;
            add.configure_field(None);
            add.refresh();
            assert_eq!(add.rows.len(), 2);
            add.key("down", false);
            add.key("right", false);
            let flyout = add.flyout.as_ref().unwrap().clone();
            assert!(!flyout.borrow().window.canBecomeKeyWindow());
            assert_eq!(flyout.borrow().rows.len(), 2);
            add.key("escape", false);
            assert!(add.model.open);
            assert!(!flyout.borrow().model.open);
            assert!(!flyout.borrow().window.isVisible());
            add.key("right", false);
            let button = flyout.borrow().rows[1].button.clone();
            button
        };
        unsafe { button.performClick(None) };
        assert_eq!(commands.try_recv().unwrap().name, "new3d:sphere");
        let add = add.borrow();
        assert!(!add.model.open);
        assert!(!add.flyout.as_ref().unwrap().borrow().window.isVisible());
    }
}

/// Runs the native palette regression on the AppKit main thread.
#[doc(hidden)]
pub fn check_palette_typing() {
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
    let parent = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(800., 600.)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { parent.setReleasedWhenClosed(false) };
    let t = Tokens::new(Scheme::Dark, Accessibility::default());
    let mut choices = Vec::new();
    for (kind, names) in [
        ("Layer", [("Delta", 20), ("Desk", 80), ("Door", 200)]),
        ("Effect", [("Delta", 10), ("Desk", 20), ("Door", 70)]),
        ("Command", [("Delete", 10), ("Detach", 20), ("Dock", 120)]),
    ] {
        for (name, count) in names {
            for i in 0..count {
                let prefix = if kind == "Effect" { "Effect · " } else { "" };
                let command = if name == "Delete" {
                    menu::palette_command("delete", &[serde_json::json!(i)])
                } else {
                    format!("{kind}:{name}:{i}")
                };
                let choice = Choice::new(format!("{prefix}{name} {i}"), command).within(kind);
                choices.push(if kind == "Command" {
                    choice
                } else {
                    choice.on_search()
                });
            }
        }
    }
    assert_eq!(choices.len(), 550);
    let (sender, receiver) = async_channel::unbounded();
    let palette = Popup::new(
        &parent,
        &t,
        Surface::Palette,
        choices.clone(),
        sender.clone(),
    );
    let mut popup = palette.borrow_mut();
    popup.shortcuts.insert(
        menu::palette_command("delete", &[serde_json::json!(0)]),
        "⌘D".into(),
    );
    popup.refresh();
    assert_eq!(
        popup_card_size(popup.window.frame().size, POPUP_SHADOW_PAD).width,
        540.
    );
    assert!(!popup.search.isBezeled());
    assert!(!popup.search.drawsBackground());
    // Concentric with the palette's corner (31652371b).
    assert_eq!(popup.glider.cornerRadius(), f64::from(spotlight::ROW_RADIUS));
    assert_eq!(spotlight::ROW_RADIUS, spotlight::RADIUS - spotlight::ROW_INSET);
    assert_eq!(popup.scroll.frame().origin.y, spotlight::FOOTER);
    assert!(popup.chrome.as_ref().unwrap().clear.isHidden());

    let first_button = popup.rows[0].button.clone();
    let mask = popup.scroll.layer().unwrap().mask().unwrap();
    let shape = popup_shape(&t, Surface::Palette);
    let selected = |button: &NSButton| {
        button
            .accessibilityValue()
            .and_then(|value| value.downcast::<NSString>().ok())
            .is_some_and(|value| value.to_string() == "Selected")
    };
    let edits = [
        ("d", 60, "60 shown · 490 more"),
        ("de", 60, "60 shown · 100 more"),
        ("del", 40, "40 results"),
        ("", 150, "150 results"),
    ];
    for (query, count, footer) in edits {
        popup.search.setStringValue(&NSString::from_str(query));
        let start = std::time::Instant::now();
        popup.searched();
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        println!("{query:?}: {elapsed:.3} ms, {} rows", popup.rows.len());

        assert_eq!(popup.rows.len(), count, "{query:?}");
        assert_eq!(
            popup.scroll.layer().unwrap().mask().as_deref(),
            Some(&*mask)
        );
        assert_eq!(popup.lit_row_place, (!query.is_empty()).then_some(0));
        assert_eq!(popup.rows[0].button, first_button, "row control is reused");
        assert!(popup.layout_cache.shortcut_widths.is_empty());
        let chrome = popup.chrome.as_ref().unwrap();
        assert_eq!(chrome.count.stringValue().to_string(), footer);
        assert_eq!(chrome.clear.isHidden(), query.is_empty());
        assert_eq!(
            popup.rows[0]
                .button
                .accessibilityHelp()
                .unwrap()
                .to_string(),
            "⌘D"
        );
        let controls = popup.list.subviews().to_vec();
        let labels: Vec<_> = controls
            .iter()
            .filter_map(|view| view.downcast_ref::<NSTextField>())
            .filter(|label| !label.isHidden())
            .collect();
        assert!(labels.iter().all(|label| {
            let text = label.stringValue().to_string();
            text != "⌘D" && !text.ends_with("more · type to narrow")
        }));
        assert_eq!(
            controls
                .iter()
                .filter_map(|view| view.downcast_ref::<NSButton>())
                .filter(|button| !button.isHidden())
                .count(),
            count
        );
        let (rows, _) = popup.model.rows_and_unlisted();
        let mut previous_end = 0.;
        for (place, row) in popup.rows.iter().enumerate() {
            assert_eq!(row.kind, rows[place]);
            let PickerRow::Choice(index) = row.kind else {
                panic!("unexpected provider")
            };
            let choice = &popup.model.choices[index];
            assert_eq!(row.button.tag(), place as isize);
            assert_eq!(row.button.frame(), row.rect);
            assert_eq!(row.rect.size.height, f64::from(shape.row));
            assert!(row.rect.origin.y >= previous_end);
            previous_end = row.rect.origin.y + row.rect.size.height;
            assert!(!row.button.isHidden());
            assert_eq!(
                NSAccessibility::accessibilityIdentifier(&*row.button)
                    .unwrap()
                    .to_string(),
                format!("shell.palette.{}", choice.command)
            );
            assert_eq!(
                NSAccessibility::accessibilityLabel(&*row.button)
                    .unwrap()
                    .to_string(),
                choice.label
            );
            assert_eq!(selected(&row.button), place == 0 && !query.is_empty());
            let title = labels.iter().find(|label| {
                label.stringValue().to_string() == choice.label
                    && label.frame().origin.y >= row.rect.origin.y
                    && label.frame().origin.y + label.frame().size.height <= previous_end
            });
            assert!(
                title.is_some(),
                "title missing inside the row for {}",
                choice.label
            );
        }
        if query == "de" {
            popup.model.navigate("down");
            popup.light(true);
            assert!(!selected(&popup.rows[0].button));
            assert!(selected(&popup.rows[1].button));
        }
    }
    // Measure edits with the row pools warm, including clearing the query
    // back to the unpaged list. Track each query so a slower path cannot hide
    // behind the other edits.
    let mut samples: [Vec<f64>; 4] = Default::default();
    for _ in 0..30 {
        for (sample, (query, _, _)) in samples.iter_mut().zip(edits) {
            objc2::rc::autoreleasepool(|_| {
                popup.search.setStringValue(&NSString::from_str(query));
                let start = std::time::Instant::now();
                popup.searched();
                sample.push(start.elapsed().as_secs_f64() * 1000.);
            });
        }
    }
    for (sample, (query, _, _)) in samples.iter_mut().zip(edits) {
        sample.sort_by(f64::total_cmp);
        let median = sample[sample.len() / 2];
        let p95 = sample[(sample.len() * 95).div_ceil(100) - 1];
        let max = sample[sample.len() - 1];
        println!("{query:?}: median {median:.3} ms, p95 {p95:.3} ms, max {max:.3} ms");
        if !cfg!(debug_assertions) {
            assert!(p95 < 2., "{query:?} p95 took {p95:.3} ms");
        }
    }

    popup.tokens = Tokens::new(Scheme::Light, Accessibility::default());
    popup.restyle();
    assert!(
        unsafe { first_button.superview() }.is_none(),
        "restyling discards the previous controls"
    );
    assert_eq!(popup.rows.len(), 150);
    popup.search.setStringValue(&NSString::from_str("de"));
    popup.searched();
    let title = popup
        .list
        .subviews()
        .to_vec()
        .into_iter()
        .filter_map(|view| view.downcast::<NSTextField>().ok())
        .find(|label| !label.isHidden() && label.stringValue().to_string() == "Delete 0")
        .unwrap();
    let attr = title.attributedStringValue();
    let font_at = |at| unsafe {
        attr.attribute_atIndex_effectiveRange(NSFontAttributeName, at, std::ptr::null_mut())
            .unwrap()
            .downcast::<NSFont>()
            .unwrap()
    };
    let color_at = |at| unsafe {
        attr.attribute_atIndex_effectiveRange(
            NSForegroundColorAttributeName,
            at,
            std::ptr::null_mut(),
        )
        .unwrap()
        .downcast::<NSColor>()
        .unwrap()
    };
    assert_eq!(
        font_at(0),
        NSFont::systemFontOfSize_weight(f64::from(t.typography.body), unsafe {
            NSFontWeightSemibold
        },)
    );
    assert_eq!(
        font_at(2),
        NSFont::systemFontOfSize(f64::from(t.typography.body))
    );
    assert_eq!(
        color_at(0),
        native_color(popup.tokens.colors.selected_danger)
    );
    assert!(color_at(2).alphaComponent() < color_at(0).alphaComponent());

    popup.model.open = true;
    let original_frame = popup.window.frame();
    popup.set_cmd_held(true);
    assert_eq!(popup.layout_cache.badges.len(), 9);
    for (place, badge) in popup.layout_cache.badges.iter().enumerate() {
        assert!(!badge.label.isHidden());
        assert_eq!(
            badge.label.stringValue().to_string(),
            (place + 1).to_string()
        );
        assert_eq!(
            badge.label.frame().origin.y,
            popup.rows[place].rect.origin.y + 7.
        );
        assert_eq!(badge.label.frame().size, NSSize::new(20., 20.));
    }
    assert_eq!(
        popup.layout_cache.badges[0].label.textColor().unwrap(),
        native_color(popup.tokens.colors.accent)
    );
    popup.key("down", false);
    assert_eq!(
        popup.layout_cache.badges[1].label.textColor().unwrap(),
        native_color(popup.tokens.colors.accent)
    );
    popup.set_cmd_held(false);
    assert!(
        popup
            .layout_cache
            .badges
            .iter()
            .all(|badge| badge.label.isHidden())
    );
    assert_eq!(popup.window.frame(), original_frame);
    let clear = popup.chrome.as_ref().unwrap().clear.clone();
    drop(popup);
    unsafe { clear.performClick(None) };
    let mut popup = palette.borrow_mut();
    assert!(popup.model.query.is_empty());
    assert!(clear.isHidden());

    let digit_event = |place: usize, flags, window| {
        let digit = NSString::from_str(&(place + 1).to_string());
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::ZERO, flags, 0., window, None, &digit, &digit, false,
            [18, 19, 20, 21, 23, 22, 26, 28, 25][place],
        ).unwrap()
    };
    let cmd = NSEventModifierFlags::Command;
    let flags = cmd | NSEventModifierFlags::Option;
    assert!(!spotlight::command_held(flags));
    let modified = digit_event(0, flags, popup.window.windowNumber());
    assert!(!popup.handle_quick_pick(&modified));
    // Save the user's defaults before exercising the real dispatch path.
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    let recents_key = NSString::from_str("PowermovePaletteRecents");
    let saved = defaults.objectForKey(&recents_key);
    for place in 0..9 {
        popup.model.open = true;
        popup.search.setStringValue(&NSString::from_str("de"));
        popup.searched();
        popup.set_cmd_held(true);
        let PickerRow::Choice(index) = popup.rows[place].kind else {
            panic!("expected choice")
        };
        let expected = popup.model.choices[index].command.clone();
        let event = digit_event(place, cmd, popup.window.windowNumber());
        assert!(popup.handle_quick_pick(&event));
        let command = receiver.try_recv().unwrap();
        let (name, args) = menu::split_palette_command(&expected);
        assert_eq!((command.name.as_str(), command.args), (name, args));
        assert_eq!(popup.model.recents.first(), Some(&expected));
        assert!(!popup.model.open);
        assert!(!popup.cmd_held);
        assert!(
            popup
                .layout_cache
                .badges
                .iter()
                .all(|badge| badge.label.isHidden())
        );
    }
    if let Some(saved) = saved {
        unsafe { defaults.setObject_forKey(Some(&saved), &recents_key) };
    } else {
        defaults.removeObjectForKey(&recents_key);
    }

    popup.model.open = true;
    popup
        .search
        .setStringValue(&NSString::from_str("no matching command"));
    popup.searched();
    popup.set_cmd_held(true);
    assert_eq!(
        popup
            .chrome
            .as_ref()
            .unwrap()
            .count
            .stringValue()
            .to_string(),
        "0 results"
    );
    assert!(
        popup
            .layout_cache
            .badges
            .iter()
            .all(|badge| badge.label.isHidden())
    );
    let event = digit_event(0, cmd, popup.window.windowNumber());
    assert!(popup.handle_quick_pick(&event));
    assert!(receiver.is_empty());
    assert!(popup.model.open);

    let fields = Popup::new(&parent, &t, Surface::Menu, choices, sender);
    let mut fields = fields.borrow_mut();
    fields.model.page = Some(2);
    fields.search.setStringValue(&NSString::from_str("de"));
    fields.searched();
    assert!(fields.search.downcast_ref::<NSSearchField>().is_some());
    assert!(fields.chrome.is_none());
    assert_eq!(fields.rows.len(), 2);
    assert_eq!(fields.rows[0].rect.origin.x, f64::from(t.space.sm));
    // Hover snaps immediately to the hovered row without sliding or lagging.
    let first = fields.rows[0].rect;
    let second = fields.rows[1].rect;
    fields.point(Some(NSPoint::new(first.origin.x + 10., first.origin.y + 4.)));
    assert_eq!(fields.glider.frame(), first);
    assert_eq!(fields.glider.alphaValue(), 1.);
    fields.point(Some(NSPoint::new(second.origin.x + 10., second.origin.y + 4.)));
    assert_eq!(fields.glider.frame(), second);
    assert_eq!(fields.glider.alphaValue(), 1.);
    fields.point(None);
    // Search query `"de"` still keeps row 0 keyed when the pointer leaves.
    assert_eq!(fields.glider.frame(), first);
    assert_eq!(fields.glider.alphaValue(), 1.);
    fields.model.keyed = None;
    fields.light(false);
    assert_eq!(fields.glider.alphaValue(), 0.);
    // Revealing a row never scrolls the list horizontally off its left inset.
    fields.reveal_checked();
    assert_eq!(fields.scroll.contentView().bounds().origin.x, 0.);
    assert!(fields.list.subviews().to_vec().iter().any(|view| {
        view.downcast_ref::<NSTextField>()
            .is_some_and(|label| label.stringValue().to_string() == "158 more · type to narrow")
    }));
}

/// The field menu's AppKit view layout; does not need a window to paint.
struct PopupLayout<'a> {
    width: f64,
    max_height: f32,
    composer: Option<ComposerPicker>,
    searchable: bool,
    tokens: &'a Tokens,
    surface: Surface,
    model: &'a Picker,
    search: &'a NSTextField,
    scroll: &'a NSScrollView,
    list: &'a PopupList,
    parts: &'a mut Vec<Retained<NSView>>,
    rows: &'a mut Vec<PopupRow>,
    cache: &'a mut PopupLayoutCache,
    target: Option<&'a PopupTarget>,
    shortcuts: &'a HashMap<String, String>,
}
impl PopupLayout<'_> {
    fn label(
        &mut self,
        text: &str,
        size: f32,
        color: u32,
        align: Option<NSTextAlignment>,
    ) -> Retained<NSTextField> {
        let mtm = MainThreadMarker::from(self.list);
        if self.surface != Surface::Palette {
            let label = popup_label(text, size, color, mtm);
            if let Some(align) = align {
                label.setAlignment(align);
            }
            self.list.addSubview(&label);
            self.parts
                .push(Retained::into_super(Retained::into_super(label.clone())));
            return label;
        }
        let pool = self
            .cache
            .labels
            .entry((size.to_bits(), color, align.map(|align| align.0)))
            .or_default();
        let place = pool.used;
        pool.used += 1;
        if let Some((label, previous)) = pool.views.get_mut(place) {
            if previous != text {
                label.setStringValue(&NSString::from_str(text));
                text.clone_into(previous);
            }
            if place >= pool.visible {
                label.setHidden(false);
            }
            return label.clone();
        }
        let label = popup_label(text, size, color, mtm);
        if let Some(align) = align {
            label.setAlignment(align);
        }
        // Keep each row's button above labels, including labels added after
        // the pool has already been used for a different query.
        if let Some(first) = self.cache.buttons.first() {
            self.list.addSubview_positioned_relativeTo(
                &label,
                NSWindowOrderingMode::Below,
                Some(&first.view),
            );
        } else {
            self.list.addSubview(&label);
        }
        pool.views.push((label.clone(), text.to_owned()));
        label
    }

    fn button(
        &mut self,
        place: usize,
        rect: NSRect,
        text: PopupButtonText,
        disclosure: Option<bool>,
        reuse: bool,
    ) -> Retained<NSButton> {
        if reuse && let Some(button) = self.cache.buttons.get_mut(place) {
            if button.text.label != text.label {
                button
                    .view
                    .setAccessibilityLabel(Some(&NSString::from_str(&text.label)));
            }
            if button.text.identifier != text.identifier {
                button
                    .view
                    .setAccessibilityIdentifier(Some(&NSString::from_str(&text.identifier)));
            }
            if button.text.help != text.help {
                let help = text.help.as_deref().map(NSString::from_str);
                button.view.setAccessibilityHelp(help.as_deref());
            }
            button.text = text;
            if button.view.isHidden() {
                button.view.setHidden(false);
            }
            if button.view.frame() != rect {
                button.view.setFrame(rect);
            }
            return button.view.clone();
        }
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                self.target.map(|t| t as &AnyObject),
                Some(sel!(pick:)),
                MainThreadMarker::from(self.list),
            )
        };
        button.setTransparent(true);
        if let Some(expanded) = disclosure {
            unsafe {
                button.setAccessibilityRole(Some(NSAccessibilityDisclosureTriangleRole));
                button.setAccessibilityExpanded(expanded);
            }
        }
        button.setAccessibilityLabel(Some(&NSString::from_str(&text.label)));
        button.setAccessibilityIdentifier(Some(&NSString::from_str(&text.identifier)));
        if let Some(help) = &text.help {
            button.setAccessibilityHelp(Some(&NSString::from_str(help)));
        }
        button.setTag(place as isize);
        button.setFrame(rect);
        self.list.addSubview(&button);
        if reuse {
            self.cache.buttons.push(PopupButton {
                view: button.clone(),
                text,
            });
        }
        button
    }

    fn rebuild(mut self, chosen: &[PickerRow], unlisted: usize) -> f64 {
        for part in self.parts.drain(..) {
            part.removeFromSuperview();
        }
        for row in self.rows.drain(..) {
            if let Some(delete_button) = row.delete_button {
                delete_button.removeFromSuperview();
            }
            if !self
                .cache
                .buttons
                .get(row.place)
                .is_some_and(|button| button.view == row.button)
            {
                row.button.removeFromSuperview();
            }
        }
        let mtm = MainThreadMarker::new().unwrap();
        let t = self.tokens;
        let (m, shape) = (t.metrics, popup_shape(t, self.surface));
        let width = self.width;
        let is_threads = self.composer == Some(ComposerPicker::Threads);
        let (inset, row_h) = if is_threads {
            (6., 30.)
        } else {
            (shape.inset as f64, shape.row as f64)
        };
        let model_rows = self.model.choices.iter().any(|c| c.provider.is_some());
        let browsing = self.model.grouped && self.model.query.is_empty();
        let is_palette = self.surface == Surface::Palette;
        let reuse_buttons = is_palette && !model_rows;
        let palette_query = is_palette.then(|| self.model.query.trim().to_lowercase());
        if is_palette && self.cache.palette_theme.is_none() {
            self.cache.palette_theme = Some(spotlight::RowTheme::new(t));
        }
        if !reuse_buttons {
            for button in self.cache.buttons.drain(..) {
                button.view.removeFromSuperview();
            }
        }
        let checks = chosen.iter().any(|row| match *row {
            PickerRow::Choice(i) => {
                let c = &self.model.choices[i];
                c.checked.is_some() || (!browsing && c.menu_icon.is_some())
            }
            PickerRow::Provider(_) => true,
            PickerRow::Category(_) => false,
        });
        let sections = !self.model.grouped && !model_rows && chosen.iter().any(|row| {
            matches!(*row, PickerRow::Choice(i) if !self.model.choices[i].category.is_empty())
        });
        let edge = inset + t.space.md as f64;
        let lead = edge
            + if checks {
                (m.symbol_inline + t.space.sm) as f64
            } else {
                0.
            };
        let caption = t.text(pm_design::Text::Caption).size;
        let caption_h = self.cache.line_height(caption, false, mtm);
        let body_h = self.cache.line_height(t.typography.body, false, mtm);
        let semibold_body_h = if model_rows {
            self.cache.line_height(t.typography.body, true, mtm)
        } else {
            body_h
        };
        let mut seen_provider = false;
        let mut y = 0.;
        let mut category = None;
        let centred = |view: &NSView, x: f64, top: f64, height: f64, width: f64, h: f64| {
            let frame = NSRect::new(
                NSPoint::new(x, top + ((height - h) / 2.).floor()),
                NSSize::new(width, h),
            );
            if view.frame() != frame {
                view.setFrame(frame);
            }
        };
        // Keep immutable model/shortcut references independent of the view pool.
        let model = self.model;
        let shortcuts = self.shortcuts;
        for (place, &row) in chosen.iter().enumerate() {
            let (index, disclosure) = match row {
                PickerRow::Choice(index) | PickerRow::Category(index) => (index, None),
                PickerRow::Provider(index) => (index, Some(self.model.provider_expanded(index))),
            };
            let flyout = matches!(row, PickerRow::Category(_));
            let c = &model.choices[index];
            let summary = disclosure.map(|_| popup_provider_summary(model, chosen, index));
            let section_break = browsing
                && place > 0
                && flyout != matches!(chosen[place - 1], PickerRow::Category(_));
            if (disclosure.is_some() && seen_provider) || section_break {
                    let padding = f64::from(t.space.xs);
                    let thickness = self.list.window().map_or(1., |window| {
                        window.backingScaleFactor().recip()
                    });
                    let line = NSBox::initWithFrame(
                        NSBox::alloc(mtm),
                        NSRect::new(
                            NSPoint::new(edge, y + padding),
                            NSSize::new((width - 2. * edge).max(0.), thickness),
                        ),
                    );
                    line.setBoxType(NSBoxType::Custom);
                    line.setBorderWidth(0.);
                    line.setFillColor(&native_color(t.colors.separator));
                    line.setAccessibilityElement(false);
                    self.list.addSubview(&line);
                    self.parts.push(Retained::into_super(line));
                    y += 2. * padding + thickness;
            }
            if disclosure.is_some() {
                seen_provider = true;
            }
            if sections && category != Some(c.category.as_str()) {
                category = Some(c.category.as_str());
                if c.category.is_empty() {
                    y += if place > 0 { t.space.sm as f64 } else { 0. };
                } else {
                    // A heading sits low in its band, nearer its own rows.
                    let heading = self.label(&c.category, caption, t.colors.muted, None);
                    let h = caption_h;
                    heading.setFrame(NSRect::new(
                        NSPoint::new(edge, y + shape.heading as f64 - h - t.space.xs as f64),
                        NSSize::new(width - edge * 2., h),
                    ));
                    y += shape.heading as f64;
                }
            }
            let detail = if disclosure.is_some() || is_palette || browsing {
                ""
            } else {
                c.detail.as_str()
            };
            let description = (!detail.is_empty()
                && self.composer.is_some_and(ComposerPicker::describes))
            .then(|| {
                popup_description(
                    detail,
                    caption,
                    t.colors.secondary,
                    (width - edge - lead).max(1.),
                    mtm,
                )
            });
            let item_h = row_h
                + if detail.is_empty() {
                    0.
                } else if let Some((_, h)) = &description {
                    h + t.space.sm as f64
                } else {
                    caption as f64 + t.space.xs as f64
                };
            let rect = NSRect::new(
                NSPoint::new(inset, y),
                NSSize::new(width - inset * 2., item_h),
            );
            let mut trailing = rect.origin.x + rect.size.width - t.space.md as f64;
            let mut item_lead = lead;
            let icon = |name: &str, x: f64| {
                let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(name),
                    None,
                )?;
                let icon = NSImageView::imageViewWithImage(&image, mtm);
                icon.setContentTintColor(Some(&native_color(t.colors.secondary)));
                icon.setSymbolConfiguration(Some(
                    &NSImageSymbolConfiguration::configurationWithPointSize_weight(
                        f64::from(m.symbol_inline - 2.),
                        unsafe { NSFontWeightRegular },
                    ),
                ));
                icon.setAccessibilityElement(false);
                centred(
                    &icon,
                    x,
                    y,
                    row_h,
                    f64::from(m.symbol_inline),
                    f64::from(m.symbol_inline),
                );
                self.list.addSubview(&icon);
                Some(Retained::into_super(Retained::into_super(icon)))
            };
            if browsing {
                if let Some(view) = c.menu_icon.and_then(|name| icon(name, edge)) {
                    self.parts.push(view);
                }
                item_lead += f64::from(m.symbol_inline + t.space.sm);
            }
            if flyout {
                trailing -= f64::from(m.symbol_inline);
                if let Some(view) = icon("chevron.right", trailing) {
                    self.parts.push(view);
                }
                trailing -= f64::from(t.space.sm);
            }
            if !is_palette && let Some(glyphs) = shortcuts.get(&c.command) {
                let hint = self.label(
                    glyphs,
                    caption,
                    t.colors.faint,
                    Some(NSTextAlignment::Right),
                );
                let w = if let Some(&width) = self.cache.shortcut_widths.get(glyphs) {
                    width
                } else {
                    let width = hint.fittingSize().width.ceil();
                    self.cache.shortcut_widths.insert(glyphs.clone(), width);
                    width
                };
                centred(&hint, trailing - w, y, row_h, w, caption_h);
                trailing -= w + t.space.lg as f64;
            }
            if let (Some(expanded), Some(summary)) = (disclosure, &summary) {
                let tertiary = if t.accessibility.increase_contrast {
                    t.colors.muted
                } else {
                    t.colors.faint
                };
                let summary = self.label(summary, caption, tertiary, Some(NSTextAlignment::Right));
                let w = summary.fittingSize().width.ceil().min((trailing - lead).max(0.) / 2.);
                centred(&summary, trailing - w, y, row_h, w, caption_h);
                trailing -= w + t.space.md as f64;

                let icon = if expanded { "chevron.down" } else { "chevron.right" };
                let chevron = NSImageView::imageViewWithImage(&symbol(icon, ""), mtm);
                chevron.setSymbolConfiguration(Some(
                    &NSImageSymbolConfiguration::configurationWithPointSize_weight(
                        (m.symbol_inline - 4.) as f64,
                        unsafe { NSFontWeightSemibold },
                    ),
                ));
                chevron.setContentTintColor(Some(&native_color(t.colors.secondary)));
                chevron.setAccessibilityElement(false);
                centred(
                    &chevron,
                    edge,
                    y,
                    row_h,
                    m.symbol_inline as f64,
                    chevron.fittingSize().height.ceil(),
                );
                self.list.addSubview(&chevron);
                self.parts.push(Retained::into_super(Retained::into_super(chevron)));
            } else if !is_palette && c.is_default {
                let hint = self.label("Default", caption, t.colors.muted, None);
                let w = hint.fittingSize().width.ceil();
                centred(&hint, trailing - w, y, row_h, w, caption_h);
                trailing -= w + t.space.md as f64;
            }
            if !is_palette && disclosure.is_none() && c.modified {
                let dot = NSBox::initWithFrame(
                    NSBox::alloc(mtm),
                    NSRect::new(
                        NSPoint::new(trailing - 6., y + ((row_h - 6.) / 2.).floor()),
                        NSSize::new(6., 6.),
                    ),
                );
                dot.setBoxType(NSBoxType::Custom);
                dot.setBorderWidth(0.);
                dot.setCornerRadius(3.);
                dot.setFillColor(&native_color(t.colors.accent));
                dot.setAccessibilityElement(false);
                self.list.addSubview(&dot);
                self.parts.push(Retained::into_super(dot));
                trailing -= 6. + t.space.sm as f64;
            }
            if !is_palette && disclosure.is_none() && c.checked == Some(true) {
                let mark = NSImageView::imageViewWithImage(&symbol("checkmark", "Checked"), mtm);
                mark.setSymbolConfiguration(Some(
                    &NSImageSymbolConfiguration::configurationWithPointSize_weight(
                        (m.symbol_inline - 2.) as f64,
                        unsafe { NSFontWeightSemibold },
                    ),
                ));
                mark.setContentTintColor(Some(&native_color(if is_threads {
                    t.colors.accent
                } else {
                    t.colors.text
                })));
                mark.setAccessibilityElement(false);
                centred(
                    &mark,
                    edge,
                    y,
                    row_h,
                    m.symbol_inline as f64,
                    mark.fittingSize().height.ceil(),
                );
                self.list.addSubview(&mark);
                self.parts
                    .push(Retained::into_super(Retained::into_super(mark)));
            } else if !browsing
                && !is_palette
                && disclosure.is_none()
                && let Some(name) = c.menu_icon
            {
                let glyph = NSImageView::imageViewWithImage(&symbol(name, ""), mtm);
                glyph.setSymbolConfiguration(Some(
                    &NSImageSymbolConfiguration::configurationWithPointSize_weight(
                        (m.symbol_inline - 2.) as f64,
                        unsafe { NSFontWeightMedium },
                    ),
                ));
                glyph.setContentTintColor(Some(&native_color(t.colors.secondary)));
                glyph.setAccessibilityElement(false);
                centred(
                    &glyph,
                    edge,
                    y,
                    row_h,
                    m.symbol_inline as f64,
                    glyph.fittingSize().height.ceil(),
                );
                self.list.addSubview(&glyph);
                self.parts
                    .push(Retained::into_super(Retained::into_super(glyph)));
            }
            const DELETE_BUTTON_SIZE: f64 = 24.;
            if !is_palette && disclosure.is_none() && c.delete_command.is_some() {
                trailing -= DELETE_BUTTON_SIZE + 2.;
            }
            let display_label = if disclosure.is_some() || flyout {
                c.category.clone()
            } else if self.model.grouped {
                c.label.clone()
            } else {
                c.display_label(&self.model.query)
            };
            let title_color = if disclosure.is_some() {
                t.colors.secondary
            } else {
                t.colors.text
            };
            let title_size = t.typography.body;
            if let Some(query) = &palette_query {
                if place == self.cache.palette_rows.len() {
                    let below = self
                        .cache
                        .buttons
                        .first()
                        .map(|button| &*button.view as &NSView);
                    self.cache
                        .palette_rows
                        .push(spotlight::RowDecoration::new(self.list, below, t));
                }
                let decoration = &mut self.cache.palette_rows[place];
                decoration.update(
                    self.cache.palette_theme.as_mut().unwrap(),
                    &display_label,
                    &c.command,
                    &c.category,
                    query,
                    self.model.lit() == Some(place),
                );
                decoration.layout(rect, body_h);
                decoration.set_hidden(false);
            } else {
                let medium_weight = is_threads
                    && disclosure.is_none()
                    && (c.checked == Some(true) || c.menu_icon.is_some());
                let (title, title_h) =
                    if disclosure.is_some() || c.font.is_some() || medium_weight {
                        let title = popup_label(&display_label, title_size, title_color, mtm);
                        let height = if disclosure.is_some() {
                            title.setFont(Some(&NSFont::systemFontOfSize_weight(
                                f64::from(title_size),
                                unsafe { NSFontWeightSemibold },
                            )));
                            semibold_body_h
                        } else if medium_weight {
                            title.setFont(Some(&NSFont::systemFontOfSize_weight(
                                f64::from(title_size),
                                unsafe { NSFontWeightMedium },
                            )));
                            body_h
                        } else if let Some(face) = c.font.as_ref().and_then(|family| {
                            NSFontManager::sharedFontManager(mtm).fontWithFamily_traits_weight_size(
                                &NSString::from_str(family),
                                NSFontTraitMask::empty(),
                                5,
                                t.typography.reading as f64,
                            )
                        }) {
                            title.setFont(Some(&face));
                            title.fittingSize().height.ceil()
                        } else {
                            body_h
                        };
                        self.list.addSubview(&title);
                        self.parts
                            .push(Retained::into_super(Retained::into_super(title.clone())));
                        (title, height)
                    } else {
                        (
                            self.label(&display_label, title_size, title_color, None),
                            body_h,
                        )
                    };
                let mut title_lead = if disclosure.is_some() {
                    edge + f64::from(m.symbol_inline + t.space.xs)
                } else {
                    item_lead + f64::from(c.indent.min(6)) * 12.
                };
                if disclosure.is_none()
                    && let Some(rgb) = c.swatch
                {
                    let swatch = NSBox::initWithFrame(
                        NSBox::alloc(mtm),
                        NSRect::new(
                            NSPoint::new(title_lead, y + ((row_h - 8.) / 2.).floor()),
                            NSSize::new(8., 8.),
                        ),
                    );
                    swatch.setBoxType(NSBoxType::Custom);
                    swatch.setBorderWidth(1.);
                    swatch.setBorderColor(&native_color(t.colors.separator));
                    swatch.setCornerRadius(4.);
                    swatch.setFillColor(&native_color(rgb));
                    swatch.setAccessibilityElement(false);
                    self.list.addSubview(&swatch);
                    self.parts.push(Retained::into_super(swatch));
                    title_lead += 8. + t.space.sm as f64;
                }
                centred(
                    &title,
                    title_lead,
                    y,
                    row_h,
                    (trailing - title_lead).max(0.),
                    title_h,
                );
            }
            if let Some((detail, height)) = description {
                detail.setFrame(NSRect::new(
                    NSPoint::new(lead, y + row_h - t.space.xs as f64),
                    NSSize::new((trailing - lead).max(1.), height),
                ));
                self.list.addSubview(&detail);
                self.parts.push(Retained::into_super(Retained::into_super(detail)));
            } else if !detail.is_empty() {
                let detail = self.label(detail, caption, t.colors.secondary, None);
                centred(
                    &detail,
                    lead,
                    y + row_h - t.space.xs as f64,
                    item_h - row_h,
                    (trailing - lead).max(0.),
                    caption_h,
                );
            }
            // The whole row takes the press; it draws nothing itself.
            let label = if let Some(summary) = summary {
                format!("{display_label}, {summary}")
            } else if c.is_default {
                format!("{display_label}, Default")
            } else {
                display_label
            };
            let identifier = if flyout {
                format!("shell.add-category.{}", c.category)
            } else if disclosure.is_some() {
                format!("shell.model-provider.{}", c.provider.as_deref().unwrap_or_default())
            } else {
                format!("shell.palette.{}", c.command)
            };
            let help = shortcuts
                .get(&c.command)
                .cloned()
                .or_else(|| (!detail.is_empty()).then(|| detail.to_owned()));
            let button = self.button(
                place,
                rect,
                PopupButtonText {
                    label,
                    identifier,
                    help,
                },
                disclosure,
                reuse_buttons,
            );
            let delete_button = (!is_palette && disclosure.is_none() && c.delete_command.is_some())
                .then(|| {
                    let delete = unsafe {
                        NSButton::buttonWithImage_target_action(
                            &symbol("trash", "Delete Thread"),
                            self.target.map(|t| t as &AnyObject),
                            Some(sel!(pickAction:)),
                            mtm,
                        )
                    };
                    delete.setBordered(false);
                    delete.setSymbolConfiguration(Some(
                        &NSImageSymbolConfiguration::configurationWithPointSize_weight(
                            12.,
                            unsafe { NSFontWeightRegular },
                        ),
                    ));
                    delete.setContentTintColor(Some(&native_color(t.colors.muted)));
                    delete.setToolTip(Some(&NSString::from_str("Delete Thread")));
                    delete.setAccessibilityLabel(Some(&NSString::from_str("Delete Thread")));
                    delete.setAccessibilityIdentifier(Some(&NSString::from_str(&format!(
                        "shell.palette.delete.{}",
                        c.command
                    ))));
                    delete.setTag(place as isize);
                    delete.setFrame(NSRect::new(
                        NSPoint::new(
                            rect.origin.x + rect.size.width - f64::from(t.space.xs) - DELETE_BUTTON_SIZE,
                            y + ((row_h - DELETE_BUTTON_SIZE) / 2.).floor(),
                        ),
                        NSSize::new(DELETE_BUTTON_SIZE, DELETE_BUTTON_SIZE),
                    ));
                    delete.setHidden(true);
                    self.list.addSubview(&delete);
                    delete
                });
            self.rows.push(PopupRow {
                place,
                kind: row,
                rect,
                button,
                delete_button,
            });
            y += item_h;
            if c.separator_after && place + 1 < chosen.len() {
                let padding = f64::from(t.space.xs);
                let thickness = self
                    .list
                    .window()
                    .map_or(1., |window| window.backingScaleFactor().recip());
                let line = NSBox::initWithFrame(
                    NSBox::alloc(mtm),
                    NSRect::new(
                        NSPoint::new(edge, y + padding),
                        NSSize::new((width - 2. * edge).max(0.), thickness),
                    ),
                );
                line.setBoxType(NSBoxType::Custom);
                line.setBorderWidth(0.);
                line.setFillColor(
                    &native_color(t.colors.separator).colorWithAlphaComponent(0.55),
                );
                line.setAccessibilityElement(false);
                self.list.addSubview(&line);
                self.parts.push(Retained::into_super(line));
                y += 2. * padding + thickness;
            }
        }
        if unlisted > 0 && !is_palette {
            let note = self.label(
                &format!("{unlisted} more · type to narrow"),
                caption,
                t.colors.muted,
                None,
            );
            centred(&note, edge, y, row_h, width - edge * 2., caption_h);
            y += row_h;
        }
        if let Some(note) = model.note() {
            let note = popup_label(note, t.typography.body, t.colors.muted, mtm);
            note.setAccessibilityElement(true);
            centred(&note, lead, y, row_h, (width - lead - edge).max(0.), body_h);
            self.list.addSubview(&note);
            self.parts
                .push(Retained::into_super(Retained::into_super(note)));
            y += row_h;
        } else if chosen.is_empty() {
            let none = self.label(
                "No Results",
                t.typography.body,
                t.colors.muted,
                Some(NSTextAlignment::Center),
            );
            centred(&none, inset, 0., row_h, width - inset * 2., body_h);
            y = row_h;
        }
        for pool in self.cache.labels.values_mut() {
            for (label, _) in pool.views.iter().take(pool.visible).skip(pool.used) {
                label.setHidden(true);
            }
            pool.visible = std::mem::take(&mut pool.used);
        }
        for button in self.cache.buttons.iter().skip(chosen.len()) {
            if !button.view.isHidden() {
                button.view.setHidden(true);
            }
        }
        for decoration in self.cache.palette_rows.iter().skip(chosen.len()) {
            decoration.set_hidden(true);
        }
        let field_h = if is_palette {
            24.
        } else if is_threads && self.searchable {
            body_h
        } else if self.searchable {
            self.search.fittingSize().height.ceil()
        } else {
            0.
        };
        let title_h = if model.grouped { body_h + inset } else { 0. };
        let (above, below) = if is_palette {
            (spotlight::HEADER, spotlight::FOOTER)
        } else if is_threads && self.searchable {
            (38., inset)
        } else {
            (
                if self.searchable {
                    inset * 2. + title_h + field_h
                } else {
                    inset
                },
                inset,
            )
        };
        let shown = y.min(self.max_height as f64 - above - below).max(row_h);
        let height = above + shown + below;
        let (left, right, top) = if is_palette {
            (44., 44., (spotlight::HEADER - field_h) / 2.)
        } else if is_threads && self.searchable {
            (
                edge + f64::from(m.symbol_inline + t.space.sm) - 2.,
                edge,
                (above - field_h) / 2.,
            )
        } else {
            (inset, inset, inset + title_h)
        };
        let search_frame = NSRect::new(
            NSPoint::new(left, height - top - field_h),
            NSSize::new(width - left - right, field_h),
        );
        if self.search.frame() != search_frame {
            self.search.setFrame(search_frame);
        }
        if is_threads
            && self.searchable
            && let Some(body) = unsafe { self.search.superview() }
        {
            let glyph = NSImageView::imageViewWithImage(&symbol("magnifyingglass", ""), mtm);
            glyph.setSymbolConfiguration(Some(
                &NSImageSymbolConfiguration::configurationWithPointSize_weight(
                    f64::from(m.symbol_inline - 2.),
                    unsafe { NSFontWeightMedium },
                ),
            ));
            glyph.setContentTintColor(Some(&native_color(t.colors.muted)));
            glyph.setAccessibilityElement(false);
            let icon_h = glyph.fittingSize().height.ceil();
            glyph.setFrame(NSRect::new(
                NSPoint::new(edge, height - above + ((above - icon_h) / 2.).floor()),
                NSSize::new(f64::from(m.symbol_inline), icon_h),
            ));
            body.addSubview(&glyph);
            self.parts
                .push(Retained::into_super(Retained::into_super(glyph)));
            let thickness = self
                .list
                .window()
                .map_or(1., |window| window.backingScaleFactor().recip());
            let line = NSBox::initWithFrame(
                NSBox::alloc(mtm),
                NSRect::new(
                    NSPoint::new(0., height - above),
                    NSSize::new(width, thickness),
                ),
            );
            line.setBoxType(NSBoxType::Custom);
            line.setBorderWidth(0.);
            line.setFillColor(&native_color(t.colors.separator).colorWithAlphaComponent(0.55));
            line.setAccessibilityElement(false);
            body.addSubview(&line);
            self.parts.push(Retained::into_super(line));
        }
        if model.grouped
            && let Some(body) = unsafe { self.search.superview() }
        {
            let title = popup_label("Add", t.typography.body, t.colors.text, mtm);
            title.setFont(Some(&NSFont::systemFontOfSize_weight(
                f64::from(t.typography.body),
                unsafe { NSFontWeightSemibold },
            )));
            title.setAccessibilityElement(true);
            title.setFrame(NSRect::new(
                NSPoint::new(edge, height - inset - body_h),
                NSSize::new(width - 2. * edge, body_h),
            ));
            body.addSubview(&title);
            self.parts
                .push(Retained::into_super(Retained::into_super(title)));
        }
        self.scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        let scroll_frame = NSRect::new(NSPoint::new(0., below), NSSize::new(width, shown));
        if self.scroll.frame() != scroll_frame {
            self.scroll.setFrame(scroll_frame);
        }
        // More rows than fit: the list fades out at the bottom edge, so a
        // row is never cut there, and scrolls a fade's length past its end,
        // so the last row comes clear of it.
        let more = y > shown + 0.5;
        let list_frame = NSRect::new(
            NSPoint::ZERO,
            NSSize::new(width, if more { y + POPUP_FADE } else { y }),
        );
        if self.list.frame() != list_frame {
            self.list.setFrame(list_frame);
        }
        let mask = (more, width, shown);
        if self.cache.mask != Some(mask) {
            self.scroll.setWantsLayer(true);
        }
        if self.cache.mask != Some(mask)
            && let Some(layer) = self.scroll.layer()
        {
            let fade = more.then(|| {
                let fade = CAGradientLayer::new();
                unsafe {
                    fade.setColors(Some(&NSArray::from_retained_slice(&[
                        mask_stop(&NSColor::clearColor()),
                        mask_stop(&NSColor::blackColor()),
                    ])));
                }
                fade.setLocations(Some(&NSArray::from_retained_slice(&[
                    NSNumber::new_f64(0.),
                    NSNumber::new_f64(POPUP_FADE / shown),
                ])));
                // The scroll view's layer is flipped: its bottom edge is 1.
                fade.setStartPoint(NSPoint::new(0.5, 1.));
                fade.setEndPoint(NSPoint::new(0.5, 0.));
                fade.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, shown)));
                fade
            });
            unsafe { layer.setMask(fade.as_deref().map(|f| &**f)) };
            self.cache.mask = Some(mask);
        }
        self.list.scrollPoint(NSPoint::ZERO);
        height
    }
}

fn popup_checked_row<'a>(model: &Picker, rows: &'a [PopupRow]) -> Option<&'a PopupRow> {
    rows.iter().find(|row| {
        matches!(row.kind, PickerRow::Choice(index) if model.choices[index].checked == Some(true))
    })
}

fn reveal_popup_check(model: &Picker, rows: &[PopupRow], list: &PopupList, scroll: &NSScrollView) {
    if let Some(row) = popup_checked_row(model, rows) {
        let mut rect = row.rect;
        let room = scroll.frame().size.height;
        rect.origin.x = 0.;
        rect.size.width = 1.;
        rect.origin.y = (rect.origin.y - (room - rect.size.height) / 2.).max(0.);
        rect.size.height = room;
        list.scrollRectToVisible(rect);
    }
}

fn popup_checked_offset(
    model: &Picker,
    rows: &[PopupRow],
    scroll: &NSScrollView,
    height: f64,
    row_height: f32,
) -> Option<f32> {
    let row = popup_checked_row(model, rows)?;
    let frame = scroll.frame();
    let row_y = row.rect.origin.y - scroll.contentView().bounds().origin.y;
    Some((height - frame.origin.y - frame.size.height + row_y + row_height as f64 / 2.) as f32)
}

/// Renders the same AppKit menu views against an opaque fallback material
/// for review. The caller composites the bitmap over the panel capture at
/// the returned screen-point frame. No Cocoa window or input is involved.
#[doc(hidden)]
pub fn capture_agent_picker(
    t: &Tokens,
    input: &serde_json::Value,
    owner: crate::layout::Rect,
    anchor: crate::layout::Rect,
    query: &str,
) -> Option<(Vec<u8>, crate::layout::Rect, Vec<String>)> {
    use crate::layout::Rect;
    let mtm = MainThreadMarker::new()?;
    let kind = ComposerPicker::named(input["picker"].as_str());
    let searchable = kind.is_none() || input["search"] == true;
    let surface = Surface::Menu;
    let available = if kind.is_some() { composer_picker_interior(owner) } else { owner };
    let width = kind.map_or(t.metrics.field_menu_width, ComposerPicker::width).min(available.w);
    let shape = popup_shape(t, surface);
    let root = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    root.setBoxType(NSBoxType::Custom);
    root.setCornerRadius(shape.radius as f64);
    root.setBorderWidth(1.);
    root.setBorderColor(&native_color(t.colors.separator));
    root.setFillColor(&native_color(t.colors.floating));
    root.setContentViewMargins(NSSize::ZERO);
    let appearance = NSAppearance::appearanceNamed(unsafe {
        if t.scheme == Scheme::Dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua }
    })?;
    root.setAppearance(Some(&appearance));
    let body = root.contentView()?;
    let (search, scroll, list) = popup_controls(
        mtm,
        &body,
        t,
        input["placeholder"].as_str().unwrap_or_default(),
        surface,
    );
    if surface != Surface::Palette {
        configure_threads_search_field(&search, t, kind == Some(ComposerPicker::Threads));
    }
    search.setHidden(!searchable);
    search.setStringValue(&NSString::from_str(query));
    let mut model = Picker {
        choices: input["options"].as_array()?.iter().enumerate().map(|(i, o)| {
            let mut c = Choice::new(o["label"].as_str().unwrap_or_default(), i.to_string())
                .within(o["category"].as_str().unwrap_or_default())
                .detail(o["detail"].as_str().unwrap_or_default());
            c.checked = o["checked"].as_bool();
            c.is_default = o["default"] == true;
            c.informational = o["informational"] == true;
            if o["icon"].as_str() == Some("plus") {
                c.menu_icon = Some("plus");
            }
            if o["separatorAfter"] == true {
                c.separator_after = true;
            }
            if o["deleteValue"].is_string() {
                c.delete_command = Some(format!("delete:{i}"));
            }
            c
        }).collect(),
        ..Default::default()
    };
    let providers = kind == Some(ComposerPicker::Model) && input["providerSections"].is_object();
    if providers {
        for (choice, option) in model.choices.iter_mut().zip(input["options"].as_array()?) {
            choice.provider = option["provider"].as_str().map(str::to_owned);
        }
        model.open_providers(serde_json::from_value(input["providerSections"].clone()).ok()?);
        if let Some(id) = input["collapseProvider"].as_str() {
            let index = model.choices.iter().position(|c| c.provider.as_deref() == Some(id))?;
            model.toggle_provider(index, Some(false))?;
        }
    }
    let (chosen, unlisted) = model.search_and_list(query.to_owned());
    let mut cache = PopupLayoutCache::default();
    let mut parts = vec![];
    let mut rows = vec![];
    let height = PopupLayout {
        width: width as f64,
        max_height: if providers {
            model_picker_frame(owner, anchor, (width, t.metrics.field_menu_height)).h
        } else {
            t.metrics.field_menu_height.min(available.h)
        },
        composer: kind,
        searchable,
        tokens: t,
        surface,
        model: &model,
        search: &search,
        scroll: &scroll,
        list: &list,
        parts: &mut parts,
        rows: &mut rows,
        cache: &mut cache,
        target: None,
        shortcuts: &HashMap::new(),
    }
    .rebuild(&chosen, unlisted);
    if input["verifyProviderStyle"] == true {
        verify_provider_layout(t, &model, &rows, &parts);
    }
    root.setFrameSize(NSSize::new(width as f64, height));
    root.layoutSubtreeIfNeeded();
    reveal_popup_check(&model, &rows, &list, &scroll);
    let clipped = model.choices.iter().filter(|row| !row.detail.is_empty()).filter(|row| {
        parts.iter().filter_map(|p| p.downcast_ref::<NSTextField>())
            .find(|f| f.stringValue().to_string() == row.detail)
            .is_some_and(|f| {
                let frame = f.frame();
                let (_, required) = popup_description(&row.detail, t.text(pm_design::Text::Caption).size, t.colors.secondary, frame.size.width, mtm);
                required > frame.size.height + 0.5
            })
    }).map(|row| row.detail.clone()).collect();
    let rect = root.bounds();
    let bitmap = root.bitmapImageRepForCachingDisplayInRect(rect)?;
    appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
        root.cacheDisplayInRect_toBitmapImageRep(rect, &bitmap);
    }));
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
    }?;
    let h = height as f32;
    let frame = if providers {
        model_picker_frame(owner, anchor, (width, h))
    } else if kind.is_some() {
        composer_picker_frame(owner, anchor, (width, h), popup_checked_offset(&model, &rows, &scroll, height, shape.row))
    } else {
        // .18's unmeasured composer buttons used the palette's fallback.
        Rect { x: owner.x + (owner.w - width) / 2., y: owner.y + owner.h - h - t.metrics.toolbar, w: width, h }
    };
    Some((unsafe { png.as_bytes_unchecked() }.to_vec(), frame, clipped))
}

/// Optional assertions for the window-free capture fixtures.
fn verify_provider_layout(t: &Tokens, model: &Picker, rows: &[PopupRow], parts: &[Retained<NSView>]) {
    let mut headers = Vec::new();
    let mut correct_label_colors = true;
    for row in rows {
        let (label, color) = match row.kind {
            PickerRow::Category(_) => continue,
            PickerRow::Provider(index) => {
                headers.push(row.rect);
                (model.choices[index].category.clone(), t.colors.secondary)
            }
            PickerRow::Choice(index) => (
                model.choices[index].display_label(&model.query),
                t.colors.text,
            ),
        };
        correct_label_colors &= parts
            .iter()
            .filter_map(|part| part.downcast_ref::<NSTextField>())
            .any(|field| {
                field.stringValue().to_string() == label
                    && field.frame().origin.y >= row.rect.origin.y
                    && field.frame().origin.y < row.rect.origin.y + row.rect.size.height
                    && field.textColor().as_deref() == Some(&*native_color(color))
            });
    }
    let separators: Vec<_> = parts
        .iter()
        .filter_map(|part| part.downcast_ref::<NSBox>())
        .collect();
    let expected = headers.len().saturating_sub(1);
    let correct_separators = separators.len() == expected
        && separators.iter().zip(headers.iter().skip(1)).all(|(line, header)| {
            let frame = line.frame();
            let below_line = header.origin.y - (frame.origin.y + frame.size.height);
            *line.fillColor() == *native_color(t.colors.separator)
                && (frame.size.height - 1.).abs() < 0.01
                && (below_line - f64::from(t.space.xs)).abs() < 0.01
        });
    assert_eq!(
        (correct_label_colors, correct_separators),
        (true, true),
        "provider label colors and separators (expected {expected} separators)"
    );
}

impl Popup {
    fn set_cmd_held(&mut self, held: bool) {
        if self.surface == Surface::Palette && self.cmd_held != held {
            self.cmd_held = held;
            self.sync_badges();
        }
    }

    fn sync_badges(&mut self) {
        let count = if self.cmd_held && self.model.open {
            self.rows.len().min(spotlight::QUICK_PICKS)
        } else {
            0
        };
        let cache = &mut self.layout_cache;
        for (place, row) in self.rows.iter().take(count).enumerate() {
            if cache.badges.len() == place {
                cache.badges.push(spotlight::Badge::new(
                    place,
                    &self.list,
                    &row.button,
                    &self.tokens,
                ));
            }
            cache.badges[place].show(
                row.rect,
                cache.palette_theme.as_ref().unwrap(),
                self.lit_row_place == Some(place),
            );
        }
        for badge in cache.badges.iter().skip(count) {
            if !badge.label.isHidden() {
                badge.label.setHidden(true);
            }
        }
    }

    fn handle_quick_pick(&mut self, event: &NSEvent) -> bool {
        if self.surface != Surface::Palette
            || !self.model.open
            || !spotlight::command_held(event.modifierFlags())
        {
            return false;
        }
        let key = chord(event);
        let Some([digit @ b'1'..=b'9']) = key.strip_prefix("cmd+").map(str::as_bytes) else {
            return false;
        };
        let place = usize::from(digit - b'1');
        if let Some(PickerRow::Choice(index)) = self.rows.get(place).map(|row| row.kind) {
            self.pick_choice(index, true);
        }
        // The palette owns these chords even when that place is empty.
        true
    }

    fn dispatch_choice(&mut self, name: &str) {
        if self.anchor.is_none() {
            save_palette_recent(&mut self.model.recents, name);
        }
        let (command, args) = menu::split_palette_command(name);
        crate::telemetry::command(command, pm_telemetry::Via::Palette);
        let _ = self.sender.try_send(Command {
            name: command.to_owned(),
            args,
            token: None,
        });
    }

    fn pick_choice(&mut self, index: usize, close: bool) {
        let Some(choice) = self.model.choices.get(index) else {
            self.hide();
            return;
        };
        let (name, stays) = (choice.command.clone(), choice.stays);
        self.dispatch_choice(&name);
        if close || !stays {
            self.picked = true;
            self.hide();
        }
    }

    fn update_row_selection(&mut self, lit: Option<usize>) {
        let lit = lit.filter(|&place| {
            self.rows
                .get(place)
                .is_some_and(|row| !matches!(row.kind, PickerRow::Provider(_)))
        });
        if self.lit_row_place == lit {
            return;
        }
        if let Some(row) = self.lit_row_place.and_then(|place| self.rows.get(place)) {
            unsafe {
                row.button
                    .setAccessibilityValue(Some(&NSString::from_str("")))
            };
            if let Some(delete) = &row.delete_button {
                delete.setHidden(true);
                delete.setContentTintColor(Some(&native_color(self.tokens.colors.muted)));
            }
        }
        if let Some(row) = lit.and_then(|place| self.rows.get(place)) {
            unsafe {
                row.button
                    .setAccessibilityValue(Some(&NSString::from_str("Selected")))
            };
            if let Some(delete) = &row.delete_button {
                delete.setHidden(false);
            }
        }
        if let Some(theme) = &self.layout_cache.palette_theme {
            for place in [self.lit_row_place, lit].into_iter().flatten() {
                if let Some(row) = self.layout_cache.palette_rows.get_mut(place) {
                    row.light(theme, lit == Some(place));
                }
            }
        }
        self.lit_row_place = lit;
        let next_hover = lit
            .and_then(|place| self.rows.get(place))
            .and_then(|row| match row.kind {
                PickerRow::Choice(idx) => self.model.choices.get(idx),
                PickerRow::Provider(_) | PickerRow::Category(_) => None,
            })
            .and_then(|choice| choice.hover_command.clone());
        if self.last_hover_command != next_hover {
            if let Some(cmd) = &next_hover {
                let _ = self.sender.try_send(Command {
                    name: cmd.clone(),
                    args: Vec::new(),
                    token: None,
                });
            } else if let Some(prev) = &self.last_hover_command
                && let Some((prefix, _)) = prev.split_once(':')
            {
                let _ = self.sender.try_send(Command {
                    name: format!("{prefix}:"),
                    args: Vec::new(),
                    token: None,
                });
            }
            self.last_hover_command = next_hover;
        }
    }

    /// Puts the highlight directly on the lit row, or hides it when none is lit.
    fn light(&mut self, _glide: bool) {
        let lit = self.model.lit();
        self.update_row_selection(lit);
        self.sync_badges();
        let Some(rect) = lit.and_then(|lit| {
            self.rows
                .iter()
                .find(|row| row.place == lit)
                .map(|row| row.rect)
        }) else {
            self.glider.setAlphaValue(0.);
            return;
        };
        self.glider.setFrame(rect);
        self.glider.setAlphaValue(1.);
    }
    fn row_at(&self, at: Option<NSPoint>) -> Option<usize> {
        at.and_then(|at| {
            self.rows
                .iter()
                .find(|row| {
                    at.x >= row.rect.origin.x
                        && at.x < row.rect.origin.x + row.rect.size.width
                        && at.y >= row.rect.origin.y
                        && at.y < row.rect.origin.y + row.rect.size.height
                })
                .map(|row| row.place)
        })
    }
    /// The pointer is at `at` in the list, or has left it.
    fn point(&mut self, at: Option<NSPoint>) {
        if self.model.point(self.row_at(at)) {
            self.light(true);
        }
        if let Some(row) = self.lit_row_place.and_then(|place| self.rows.get(place))
            && let Some(delete) = &row.delete_button
        {
            let over_delete = at.is_some_and(|pt| objc2_foundation::NSPointInRect(pt, delete.frame()));
            delete.setContentTintColor(Some(&native_color(if over_delete {
                self.tokens.colors.danger
            } else {
                self.tokens.colors.muted
            })));
        }
        if self.model.submenu.is_some() || self.flyout_category.is_some() {
            self.sync_flyout();
        }
    }
    fn shadow_pad(&self) -> f64 {
        // AppKit's shadow leaves the adjoining parent rows clickable.
        if self.flyout_parent.is_some() {
            0.
        } else {
            POPUP_SHADOW_PAD
        }
    }
    fn owns_submenu_arrow(&self, key: &str) -> bool {
        self.model.grouped
            && (self.model.submenu.is_some()
                || (key == "right" && matches!(self.model.lit_row(), Some(PickerRow::Category(_)))))
    }
    fn close_flyout(&mut self) {
        if self.flyout_category.take().is_some()
            && let Some(flyout) = &self.flyout
        {
            let mut flyout = flyout.borrow_mut();
            flyout.model.open = false;
            flyout.window.setIgnoresMouseEvents(true);
            gpui_macos::child_window::forget(&flyout.window);
            flyout.window.orderOut(None);
            if flyout.window.parentWindow().is_some() {
                self.window.removeChildWindow(&flyout.window);
            }
        }
    }
    fn sync_flyout(&mut self) {
        let Some(menu) = self.model.submenu else {
            self.close_flyout();
            return;
        };
        let Some(row) = self.rows.get(menu.parent) else {
            return;
        };
        let Some(screen) = self.window.screen().or_else(|| self.parent.screen()) else {
            return;
        };
        let screen = popup_rect(screen.visibleFrame());
        let row = self
            .window
            .convertRectToScreen(self.list.convertRect_toView(row.rect, None));
        let card = self.window.convertRectToScreen(self.shadow_host.frame());
        let width = ADD_MENU_WIDTH.min(screen.w);
        let max_height = screen.h;
        let flyout = self.flyout.get_or_insert_with(|| {
            let flyout = Self::new(
                &self.window,
                &self.tokens,
                Surface::Menu,
                Vec::new(),
                self.sender.clone(),
            );
            {
                let mut popup = flyout.borrow_mut();
                popup.flyout_parent = Some(self.me.clone());
                popup.window.set_accepts_keys(false);
                popup.set_searchable(false);
            }
            flyout
        });
        let mut flyout = flyout.borrow_mut();
        let mut bounds = flyout.window.frame();
        let changed = self.flyout_category != Some(menu.parent);
        let first_layout = flyout.built.is_none();
        let restyle = first_layout || self.tokens != flyout.tokens;
        let resize = bounds.size.width != f64::from(width) || flyout.max_height != max_height;
        if changed {
            let choices = self
                .model
                .submenu_choices()
                .into_iter()
                .map(|index| {
                    let mut choice = self.model.choices[index].clone();
                    choice.category.clear();
                    choice.detail.clear();
                    choice
                })
                .collect();
            flyout.model.choices = choices;
            flyout.list.scrollPoint(NSPoint::ZERO);
        }
        let lit = menu.lit();
        let lit_changed = flyout.model.keyed != lit;
        flyout.model.keyed = lit;
        flyout.model.open = true;
        if restyle || changed || resize {
            flyout.max_height = max_height;
            bounds.size.width = f64::from(width);
            flyout.window.setFrame_display(bounds, false);
            if restyle {
                flyout.tokens = self.tokens.clone();
                flyout.restyle();
            } else {
                flyout.refresh();
            }
        } else if lit_changed {
            flyout.light(false);
        }
        if lit_changed || changed {
            flyout.reveal();
        }
        let frame = submenu_frame(
            screen,
            popup_rect(card),
            (row.origin.y
                + row.size.height
                + f64::from(popup_shape(&self.tokens, Surface::Menu).inset)) as f32,
            (width, flyout.window.frame().size.height as f32),
        );
        let origin = NSPoint::new(f64::from(frame.x), f64::from(frame.y));
        if flyout.window.frame().origin != origin {
            flyout.window.setFrameOrigin(origin);
        }
        if self.flyout_category.is_none() {
            flyout.window.setIgnoresMouseEvents(false);
            gpui_macos::child_window::attach(&flyout.window, &self.window);
            gpui_macos::child_window::show(&flyout.window, false);
        }
        self.flyout_category = Some(menu.parent);
    }
    /// Scrolls the keyboard's row into sight (the first row with its heading).
    fn reveal(&self) {
        let Some(row) = self
            .model
            .lit()
            .and_then(|lit| self.rows.iter().find(|row| row.place == lit))
        else {
            return;
        };
        let mut rect = row.rect;
        rect.origin.x = 0.;
        rect.size.width = 1.;
        if row.place == 0 {
            rect.size.height += rect.origin.y;
            rect.origin.y = 0.;
        }
        self.list.scrollRectToVisible(rect);
        if self.row_focus {
            self.window.makeFirstResponder(Some(&row.button));
        }
    }
    fn searched(&mut self) {
        if !self.searchable {
            return;
        }
        let q = self.search.stringValue().to_string();
        if q != self.model.query {
            if self.surface == Surface::Palette {
                // Keep every command browsable with an empty search.
                self.model.page = (!q.trim().is_empty()).then_some(PALETTE_SEARCH_PAGE);
            }
            let (chosen, unlisted) = self.model.search_and_list(q);
            self.close_flyout();
            let key = self.rows_key(&chosen, unlisted);
            if self.built == Some(key) {
                self.list.scrollPoint(NSPoint::ZERO);
                self.light(false);
            } else {
                self.layout_rows(false, &chosen, unlisted, key);
            }
            if self.composer.is_some() {
                self.place_at_composer();
            }
        }
    }
    fn reveal_checked(&self) {
        reveal_popup_check(&self.model, &self.rows, &self.list, &self.scroll);
    }
    fn place_at_composer(&self) {
        let Some(anchor) = self.anchor else { return };
        let parent = popup_rect(self.parent.contentRectForFrameRect(self.parent.frame()));
        let size = popup_card_size(self.window.frame().size, self.shadow_pad());
        let dimensions = (size.width as f32, size.height as f32);
        let frame = if self.composer == Some(ComposerPicker::Model) {
            model_picker_frame(parent, popup_rect(anchor), dimensions)
        } else if self.composer == Some(ComposerPicker::Threads) {
            threads_picker_frame(
                parent,
                popup_rect(anchor),
                dimensions,
                self.tokens.metrics.gap,
            )
        } else {
            let shape = popup_shape(&self.tokens, self.surface);
            let checked = popup_checked_offset(&self.model, &self.rows, &self.scroll, size.height, shape.row);
            composer_picker_frame(parent, popup_rect(anchor), dimensions, checked)
        };
        self.window.setFrameOrigin(NSPoint::new(frame.x as f64 - POPUP_SHADOW_PAD, frame.y as f64 - POPUP_SHADOW_PAD));
    }

    fn provider_changed(&mut self, provider: &str, expanded: bool) {
        if let Some(path) = self.provider_state.as_deref()
            && let Err(error) = save_provider_state(path, provider, expanded)
        {
            eprintln!("Could not save Agent model menu state: {error}");
        }
        self.refresh_rows(true);
        self.reveal();
    }

    fn press(&self, event: &NSEvent) -> Press {
        if self.flyout_category.is_some()
            && let Some(flyout) = &self.flyout
            && event.windowNumber() == flyout.borrow().window.windowNumber()
        {
            return Press::Menu;
        }
        if event.windowNumber() == self.window.windowNumber() {
            return if objc2_foundation::NSPointInRect(event.locationInWindow(), self.shadow_host.frame()) {
                Press::Menu
            } else {
                Press::Outside
            };
        }
        let Some(window) = event.window(self.parent.mtm()) else {
            return Press::WindowChrome;
        };
        let point = event.locationInWindow();
        if let Some(view) = window.contentView().and_then(|view| view.hitTest(point)) {
            for button in [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ] {
                if window.standardWindowButton(button).is_some_and(|button| {
                    let point = button.convertPoint_fromView(point, None);
                    !button.isHiddenOrHasHiddenAncestor()
                        && objc2_foundation::NSPointInRect(point, button.bounds())
                }) {
                    return Press::WindowChrome;
                }
            }
            if event.r#type() == NSEventType::LeftMouseDown {
                if window.windowNumber() == self.parent.windowNumber() {
                    let hit = |trigger| objc2_foundation::NSPointInRect(point, trigger);
                    if self.trigger.is_some_and(hit) {
                        return Press::Trigger;
                    }
                    if self.other_triggers.iter().copied().any(hit) {
                        return Press::OtherTrigger;
                    }
                }
                if native_menu_trigger(&view) {
                    return Press::OtherTrigger;
                }
            }
            Press::Outside
        } else {
            Press::WindowChrome
        }
    }
    fn toggle(&mut self) {
        if self.model.open {
            self.hide();
            return;
        }
        let started = std::time::Instant::now();
        self.row_focus = false;
        self.model.open = true;
        if self.composer == Some(ComposerPicker::Model) {
            self.model.open_providers(load_provider_state(self.provider_state.as_deref()));
        }
        if self.surface == Surface::Palette {
            self.model.page = None;
            self.cmd_held = spotlight::command_held(NSEvent::modifierFlags_class());
        }
        self.model.search(String::new());
        self.update_row_selection(None);
        self.search.setStringValue(&NSString::from_str(""));
        self.previous = self.parent.firstResponder();
        self.glider.setAlphaValue(0.);
        self.picked = false;
        if self.stale {
            self.restyle();
        } else {
            self.refresh_if_changed();
        }
        self.sync_badges();
        let p = self.parent.frame();
        let s = popup_card_size(self.window.frame().size, self.shadow_pad());
        let origin = match self.anchor {
            // Under the control that opened it, its trailing edge on the
            // control's (as a field's pop-up menu); above it if there is no
            // room below; always inside the window.
            Some(a) => {
                let gap = self.tokens.metrics.gap as f64;
                let below = a.origin.y - gap - s.height;
                let y = if below >= p.origin.y {
                    below
                } else {
                    a.origin.y + a.size.height + gap
                };
                let x = (a.origin.x + a.size.width - s.width)
                    .min(p.origin.x + p.size.width - s.width)
                    .max(p.origin.x);
                NSPoint::new(x, y)
            }
            None => NSPoint::new(
                p.origin.x + (p.size.width - s.width) / 2.,
                p.origin.y + p.size.height - s.height - self.tokens.metrics.toolbar as f64,
            ),
        };
        self.window.setFrameOrigin(NSPoint::new(origin.x - POPUP_SHADOW_PAD, origin.y - POPUP_SHADOW_PAD));
        self.reveal_checked();
        if self.composer.is_some() {
            self.place_at_composer();
        }
        unsafe {
            let _: () = msg_send![NSObject::class(),cancelPreviousPerformRequestsWithTarget:&*self.window,selector:sel!(orderOut:),object:std::ptr::null::<AnyObject>()];
        }
        self.window.setIgnoresMouseEvents(false);
        gpui_macos::child_window::attach(&self.window, &self.parent);
        self.scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        // Only while the app is active, never over other apps (P-CHILD).
        gpui_macos::child_window::show(&self.window, true);
        self.focus_search();
        animate_as(&self.window, true, true, &self.tokens, &mut self.spring);
        // Development builds: what an open costs (`PM_NATIVE_PALETTE_TRACE`).
        if cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_PALETTE_TRACE").is_some() {
            eprintln!(
                "palette.open {:.2} ms, {} rows, fade {:.0} ms",
                started.elapsed().as_secs_f64() * 1000.,
                self.rows.len(),
                self.tokens.motion.menu_fade * 1000.
            );
        }
    }
    fn hide(&mut self) {
        self.dismiss(true);
    }
    fn dismiss(&mut self, restore_focus: bool) {
        self.model.open = false;
        self.model.submenu = None;
        self.close_flyout();
        self.set_cmd_held(false);
        self.window.setIgnoresMouseEvents(true);
        if let Some(prev) = self.last_hover_command.take()
            && let Some((prefix, _)) = prev.split_once(':')
        {
            let _ = self.sender.try_send(Command {
                name: format!("{prefix}:"),
                args: Vec::new(),
                token: None,
            });
        }
        // Closed with nothing chosen: the one who asked hears so.
        if !std::mem::take(&mut self.picked)
            && let Some(name) = self.dismiss.take()
        {
            let (name, args) = menu::split_palette_command(&name);
            let _ = self.sender.try_send(Command {
                name: name.to_owned(),
                args,
                token: None,
            });
        }
        self.dismiss = None;
        gpui_macos::child_window::forget(&self.window);
        let duration = animate_as(&self.window, false, true, &self.tokens, &mut self.spring);
        unsafe {
            let _: () = msg_send![&*self.window,performSelector:sel!(orderOut:),withObject:std::ptr::null::<AnyObject>(),afterDelay:duration];
        }
        if !restore_focus {
            return;
        }
        let menu = self.me.clone();
        // Becoming key can synchronously render GPUI. Restore after the event
        // monitor releases its popup borrow; a command may already have opened
        // a sheet/settings/new window, whose focus must take precedence.
        let (parent, popup, previous) = (
            self.parent.clone(),
            self.window.clone(),
            self.previous.clone(),
        );
        // Only while the app is active (P-CHILD): making a window key in an
        // inactive app marks it active for a moment, and the next menu then
        // ordered itself in as a real child that hid with its window.
        let restore = block2::RcBlock::new(move || {
            if menu.upgrade().is_some_and(|menu| {
                menu.try_borrow().map_or(true, |menu| menu.model.open)
            }) {
                return;
            }
            let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            let another_window = app.keyWindow().is_some_and(|key| {
                key.windowNumber() != popup.windowNumber()
                    && key.windowNumber() != parent.windowNumber()
            });
            if app.isActive()
                && !another_window
                && parent.isVisible()
                && parent.attachedSheet().is_none()
            {
                parent.makeKeyWindow();
                parent.makeFirstResponder(previous.as_deref());
            }
        });
        unsafe {
            objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&restore);
        }
    }
    /// A key the menu owns. One press glides the highlight a row; a held
    /// key steps it without the glide.
    fn key(&mut self, key: &str, repeat: bool) {
        if matches!(key, "tab" | "shift+tab") {
            let n = self.rows.len();
            if n == 0 {
                return;
            }
            let reverse = key == "shift+tab";
            // Tab walks the rows and comes back to the field past either end.
            let next = match self.model.lit().filter(|_| self.row_focus) {
                None => Some(if reverse { n - 1 } else { 0 }),
                Some(0) if reverse => None,
                Some(i) if !reverse && i + 1 >= n => None,
                Some(i) => Some(if reverse { i - 1 } else { i + 1 }),
            };
            self.row_focus = next.is_some();
            self.model.submenu = None;
            self.close_flyout();
            if next.is_some() {
                self.model.keyed = next;
                self.model.hover = None;
            } else {
                self.focus_search();
            }
            self.light(false);
            self.reveal();
            return;
        }
        let was_row_focus = self.row_focus;
        let key = if key == "space" && (self.row_focus || !self.searchable) {
            "enter"
        } else if key == "space" {
            return;
        } else {
            key
        };
        let before = self.model.lit();
        if self.model.has_provider_headers() && matches!(key, "up" | "down" | "home" | "end") {
            self.row_focus = !self.model.rows().is_empty();
        }
        if self.composer == Some(ComposerPicker::Model)
            && let Some((provider, expanded)) = self.model.provider_key(key)
        {
            self.provider_changed(&provider, expanded);
            return;
        }
        if before.is_none() && !self.searchable && !self.model.has_provider_headers()
            && matches!(key, "up" | "down" | "enter") {
            self.model.keyed = self.model.selected();
        }
        if let Some(name) = self.model.navigate(key) {
            // A row that stays leaves the menu open (`navigate` kept it so).
            self.picked = !self.model.open;
            self.dispatch_choice(&name);
        }
        if !self.model.open {
            self.hide();
        } else {
            if self.model.lit() != before || self.row_focus != was_row_focus {
                self.light(!repeat);
                self.reveal();
            }
            if self.model.submenu.is_some() || self.flyout_category.is_some() {
                self.sync_flyout();
            }
        }
    }
}
/// A command the shell carries out inside the key press that asked for it
/// (see `Host::effects`): the command palette, so typing straight after its
/// shortcut is never lost.
pub fn opens_in_place(command: &str) -> bool {
    command == "palette"
}
fn animate(
    w: &NSWindow,
    enter: bool,
    t: &Tokens,
    state: &mut Option<(std::time::Instant, pm_design::motion::Analytic)>,
) -> f64 {
    animate_as(w, enter, false, t, state)
}
/// `menu`: the command palette and pop-up menus. They fade in and out over
/// `motion.menu_fade`, eased, with no spring: there at once, as Spotlight
/// and the system's menus, and never in the way of typing.
fn animate_as(
    w: &NSWindow,
    enter: bool,
    menu: bool,
    t: &Tokens,
    state: &mut Option<(std::time::Instant, pm_design::motion::Analytic)>,
) -> f64 {
    let duration = if menu {
        t.motion.menu_fade
    } else if t.accessibility.reduce_motion {
        t.motion.reduced
    } else if enter {
        t.motion.enter
    } else {
        t.motion.exit
    } * review_slow();
    if let Some(v) = w.contentView() {
        v.setWantsLayer(true);
        if let Some(layer) = v.layer() {
            unsafe {
                let p = layer.presentationLayer();
                let from = p
                    .as_ref()
                    .map_or(if enter { 0. } else { 1. }, |p| p.opacity() as f64);
                let a: *mut AnyObject = msg_send![objc2::class!(CABasicAnimation),animationWithKeyPath:&*NSString::from_str("opacity")];
                let f: *mut AnyObject = msg_send![objc2::class!(NSNumber),numberWithDouble:from];
                let to: *mut AnyObject =
                    msg_send![objc2::class!(NSNumber),numberWithDouble:if enter{1.}else{0.}];
                let _: () = msg_send![a,setFromValue:f];
                let _: () = msg_send![a,setToValue:to];
                let _: () = msg_send![a,setDuration:duration];
                if menu {
                    let curve = NSString::from_str(if enter { "easeOut" } else { "easeIn" });
                    let timing: *mut AnyObject =
                        msg_send![objc2::class!(CAMediaTimingFunction),functionWithName:&*curve];
                    let _: () = msg_send![a,setTimingFunction:timing];
                    // No spring: a scale left from an earlier open goes too.
                    let _: () = msg_send![&*layer,removeAnimationForKey:&*NSString::from_str("pm.shell.scale")];
                }
                layer.setOpacity(if enter { 1. } else { 0. });
                let _: () = msg_send![&*layer,addAnimation:a,forKey:&*NSString::from_str("pm.shell.opacity")];
                if enter && !menu && !t.accessibility.reduce_motion {
                    let allocated: *mut AnyObject =
                        msg_send![objc2::class!(CASpringAnimation), alloc];
                    let spring: *mut AnyObject = msg_send![allocated,initWithPerceptualDuration:t.motion.enter,bounce:t.motion.bounce];
                    let spring = Retained::<AnyObject>::from_raw(spring).unwrap();
                    let key = NSString::from_str("transform.scale");
                    let _: () = msg_send![&*spring,setKeyPath:&*key];
                    let current: *mut AnyObject = p.as_ref().map_or(
                        std::ptr::null_mut(),
                        |p| msg_send![&**p,valueForKeyPath:&*key],
                    );
                    let from = if current.is_null() {
                        let n: *mut AnyObject = msg_send![objc2::class!(NSNumber),numberWithDouble:t.motion.start_scale];
                        n
                    } else {
                        current
                    };
                    let from_value: f64 = msg_send![from, doubleValue];
                    let velocity = state.as_ref().map_or(0., |(start, spring)| {
                        spring.sample(start.elapsed().as_secs_f64()).1
                    });
                    let delta = 1. - from_value;
                    let normalized = if delta.abs() > f64::EPSILON {
                        velocity / delta
                    } else {
                        0.
                    };
                    let _: () = msg_send![&*spring,setInitialVelocity:normalized];
                    let mass: f64 = msg_send![&*spring, mass];
                    let stiffness: f64 = msg_send![&*spring, stiffness];
                    let damping: f64 = msg_send![&*spring, damping];
                    *state = Some((
                        std::time::Instant::now(),
                        pm_design::motion::Analytic {
                            from: from_value,
                            velocity,
                            target: 1.,
                            mass,
                            stiffness,
                            damping,
                        },
                    ));
                    let _: () = msg_send![&*spring,setFromValue:from];
                    let to: *mut AnyObject = msg_send![objc2::class!(NSNumber),numberWithDouble:1.];
                    let _: () = msg_send![&*spring,setToValue:to];
                    let settling: f64 = msg_send![&*spring, settlingDuration];
                    let _: () = msg_send![&*spring,setDuration:settling];
                    let _: () = msg_send![&*spring,setSpeed:(1. / review_slow()) as f32];
                    let _: () = msg_send![&*layer,addAnimation:&*spring,forKey:&*NSString::from_str("pm.shell.scale")];
                }
            }
        }
    }
    duration
}
thread_local! {
    /// Where the Quit item and Cmd-Q go once the app's quit coordinator is
    /// up ([`set_quit_hook`]); before it, `terminate:` as AppKit does.
    static QUIT_HOOK: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}
/// From now on the Quit item and Cmd-Q call `hook` (the quit coordinator).
pub fn set_quit_hook(hook: impl Fn() + 'static) {
    QUIT_HOOK.with(|h| *h.borrow_mut() = Some(std::rc::Rc::new(hook)));
}
/// The Quit item's action (`menu::QUIT_ACTION`), answered by the
/// application object itself: from the first menu on (Welcome, onboarding,
/// a library that failed to open) and beside any sheet, where AppKit drops
/// `terminate:` (PM-464). Until the quit coordinator sets its hook, it
/// terminates as AppKit's own Quit does.
fn install_quit_action(app: &NSApplication) {
    use objc2::runtime::{AnyClass, AnyObject, Sel};
    extern "C-unwind" fn quit(_: *mut AnyObject, _: Sel, _sender: *mut AnyObject) {
        match QUIT_HOOK.with(|h| h.borrow().clone()) {
            Some(hook) => hook(),
            None => {
                let mtm = MainThreadMarker::new().unwrap();
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
    }
    let selector = Sel::register(std::ffi::CString::new(menu::QUIT_ACTION).unwrap().as_c_str());
    let class: &AnyClass = AnyObject::class(app);
    if class.instance_method(selector).is_some() {
        return;
    }
    // SAFETY: adds one `v@:@` method to the application's class, once.
    unsafe {
        objc2::ffi::class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            selector,
            std::mem::transmute::<
                extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
                objc2::runtime::Imp,
            >(quit),
            c"v@:@".as_ptr(),
        );
    }
}
/// The first window anywhere in the app that a sheet covers (an editor, a
/// popover, Settings, the Store, a pop-out viewer), with the deepest sheet of
/// its chain (a sheet's own sheet): what holds a quit. Sheets themselves are
/// not looked at as windows of their own.
pub fn quit_blocker_window() -> Option<(Retained<NSWindow>, Retained<NSWindow>)> {
    let mtm = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(mtm);
    let windows = app.windows();
    // The key window's sheet first: it is the one the person sees.
    let key = app.keyWindow();
    let ordered = key.into_iter().chain(windows.iter());
    for window in ordered {
        if window.isSheet() {
            continue;
        }
        let Some(mut sheet) = window.attachedSheet() else {
            continue;
        };
        while let Some(next) = sheet.attachedSheet() {
            sheet = next;
        }
        return Some((window, sheet));
    }
    None
}
/// Brings `window` forward to be answered: the app unhidden and active, the
/// window's tab chosen, a popover's parent raised first, the window key; a
/// beep says the request (a quit) stopped there.
pub fn bring_forward(window: &NSWindow) {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.unhide(None);
    app.activate();
    let mut top = objc2::Message::retain(window);
    while let Some(parent) = top.parentWindow() {
        top = parent;
    }
    if let Some(group) = top.tabGroup() {
        group.setSelectedWindow(Some(&top));
    }
    // Through the window policy, as every show is: at once while the app is
    // active, else as soon as the activation asked for above lands.
    gpui_macos::child_window::show(&top, true);
    if !std::ptr::eq(&*top, window) {
        gpui_macos::child_window::show(window, true);
    }
    NSBeep();
}
pub fn install_menus() {
    let mtm = MainThreadMarker::new().unwrap();
    install_quit_action(&NSApplication::sharedApplication(mtm));
    // Built again when the keymap changes: the old menus' delegates go.
    MENU_DELEGATES.with(|v| v.borrow_mut().clear());
    let app = NSApplication::sharedApplication(mtm);
    let root = NSMenu::new(mtm);
    let mut commands: Vec<(String, Vec<serde_json::Value>)> = vec![];
    let menus = menu::native_menus();
    let mut context_items = Vec::new();
    for (_, items) in &menus {
        for item in items {
            commands.push((item.command.clone(), item.args.clone()));
        }
    }
    let tools_start = commands.len();
    commands.extend(menu::tools().into_iter().map(|i| (i.command, i.args)));
    let timeline_tools_start = commands.len();
    commands.extend(menu::timeline_tools().into_iter().map(|i| (i.command, i.args)));
    let new_layers_start = commands.len();
    commands.extend(menu::new_layers().into_iter().map(|i| (i.command, i.args)));
    let new_file_start = commands.len();
    commands.extend(menu::new_file().into_iter().map(|i| (i.command, i.args)));
    let new3d_start = commands.len();
    commands.extend(menu::new3d().into_iter().map(|i| (i.command, i.args)));
    let view3d_start = commands.len();
    commands.extend(menu::view3d().into_iter().map(|i| (i.command, i.args)));
    let target = Target::new(mtm, commands, None);
    // Dynamic rows look the target up through MENU_TARGET.
    MENU_TARGET.with(|t| *t.borrow_mut() = Some(target.clone()));
    let delegate = |menu: &NSMenu, kind: MenuKind| {
        let d = MenuDelegate::new(mtm, kind);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*d)));
        MENU_DELEGATES.with(|v| v.borrow_mut().push(d));
    };
    let row = |label: &str, chord: &str, tag: usize| {
        let (key, flags) = menu::accelerator(chord);
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&crate::strings::apply(label)),
                Some(sel!(act:)),
                &NSString::from_str(&key),
            )
        };
        item.setKeyEquivalentModifierMask(NSEventModifierFlags(flags as _));
        item.setTag(tag as isize);
        unsafe { item.setTarget(Some(&target)) };
        item
    };
    let mut index = 0;
    for (title, items) in menus {
        let submenu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(&crate::strings::apply(title)),
        );
        // These menus dim a row whose command cannot run now (`validateMenuItem`).
        // Every menu validates its rows (`validateMenuItem`): those in
        // `STATEFUL_MENUS` dim a command that cannot run now, and all of
        // them dim what a sheet holds.
        submenu.setAutoenablesItems(true);
        if menu::DISPLAY_ONLY.contains(&title) {
            delegate(&submenu, MenuKind::DisplayOnly);
        }
        for spec in items {
            let context = (title == "View").then(|| menu::view_context(&spec.command)).flatten();
            if spec.label.is_empty() {
                let separator = NSMenuItem::separatorItem(mtm);
                submenu.addItem(&separator);
                if let Some(on_storyboard) = context {
                    context_items.push((separator, on_storyboard));
                }
                index += 1;
                continue;
            }
            let (key, flags) = menu::accelerator(&spec.chord);
            let selector = spec
                .role
                .filter(|r| *r != "services")
                .map(|s| {
                    objc2::runtime::Sel::register(std::ffi::CString::new(s).unwrap().as_c_str())
                })
                .unwrap_or(sel!(act:));
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&crate::strings::apply(&spec.label)),
                    Some(selector),
                    &NSString::from_str(&key),
                )
            };
            item.setKeyEquivalentModifierMask(NSEventModifierFlags(flags as _));
            item.setTag(index as isize);
            if spec.role.is_none() {
                unsafe {
                    item.setTarget(Some(&target));
                }
            }
            if spec.role == Some("services") {
                let services = NSMenu::new(mtm);
                item.setSubmenu(Some(&services));
                app.setServicesMenu(Some(&services));
            }
            match spec.command.as_str() {
                "workspaces" => {
                    let workspaces = NSMenu::new(mtm);
                    delegate(&workspaces, MenuKind::Workspaces);
                    item.setSubmenu(Some(&workspaces));
                }
                "timelineTools" => {
                    let tools = NSMenu::new(mtm);
                    for (i, t) in menu::timeline_tools().iter().enumerate() {
                        let item = row(&t.label, &t.chord, timeline_tools_start + i);
                        let tip = menu::TIMELINE_TOOLS
                            .iter()
                            .find(|tool| tool.0 == t.command)
                            .map_or("", |tool| tool.4);
                        if !tip.is_empty() {
                            item.setToolTip(Some(&NSString::from_str(tip)));
                        }
                        tools.addItem(&item);
                    }
                    delegate(&tools, MenuKind::DisplayOnly);
                    item.setSubmenu(Some(&tools));
                }
                "tools" => {
                    let tools = NSMenu::new(mtm);
                    for (i, t) in menu::tools().iter().enumerate() {
                        tools.addItem(&row(&t.label, &t.chord, tools_start + i));
                    }
                    delegate(&tools, MenuKind::DisplayOnly);
                    item.setSubmenu(Some(&tools));
                }
                "newFile" => {
                    let sub = NSMenu::new(mtm);
                    for (i, item) in menu::new_file().iter().enumerate() {
                        sub.addItem(&row(&item.label, &item.chord, new_file_start + i));
                    }
                    delegate(&sub, MenuKind::DisplayOnly);
                    item.setSubmenu(Some(&sub));
                }
                "newLayers" => {
                    let sub = NSMenu::new(mtm);
                    for (i, t) in menu::new_layers().iter().enumerate() {
                        sub.addItem(&row(&t.label, &t.chord, new_layers_start + i));
                    }
                    delegate(&sub, MenuKind::DisplayOnly);
                    item.setSubmenu(Some(&sub));
                }
                "new3d" => {
                    let sub = NSMenu::new(mtm);
                    for (i, t) in menu::new3d().iter().enumerate() {
                        if t.label.is_empty() {
                            sub.addItem(&NSMenuItem::separatorItem(mtm));
                        } else {
                            sub.addItem(&row(&t.label, &t.chord, new3d_start + i));
                        }
                    }
                    delegate(&sub, MenuKind::DisplayOnly);
                    item.setSubmenu(Some(&sub));
                }
                "view3d" => {
                    let sub = NSMenu::new(mtm);
                    VIEW3D_ITEMS.with(|v| v.borrow_mut().clear());
                    for (i, t) in menu::view3d().iter().enumerate() {
                        if t.label.is_empty() {
                            sub.addItem(&NSMenuItem::separatorItem(mtm));
                        } else {
                            let item = row(&t.label, &t.chord, view3d_start + i);
                            let arg = |k: usize| {
                                t.args
                                    .get(k)
                                    .and_then(|a| a.as_str())
                                    .unwrap_or("")
                                    .to_owned()
                            };
                            VIEW3D_ITEMS
                                .with(|v| v.borrow_mut().push((arg(0), arg(1), item.clone())));
                            sub.addItem(&item);
                        }
                    }
                    delegate(&sub, MenuKind::DisplayOnly);
                    item.setSubmenu(Some(&sub));
                }
                "panels" => {
                    let dynamic = NSMenu::new(mtm);
                    delegate(&dynamic, MenuKind::Panels);
                    item.setSubmenu(Some(&dynamic));
                }
                "openRecent" => {
                    let recents = NSMenu::new(mtm);
                    let clear = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str("Clear Menu"),
                            Some(sel!(clearRecentDocuments:)),
                            &NSString::from_str(""),
                        )
                    };
                    recents.addItem(&clear);
                    item.setSubmenu(Some(&recents));
                }
                _ => {}
            }
            if matches!(
                spec.command.as_str(),
                "tools" | "new3d" | "newLayers" | "newFile" | "view3d"
            ) {
                // In an auto-enabling menu an item with no action is disabled;
                // its submenu's own action keeps the parent enabled.
                if let Some(sub) = item.submenu() {
                    unsafe {
                        item.setTarget(Some(&sub));
                        item.setAction(Some(sel!(submenuAction:)));
                    }
                }
            }
            // Panels, Workspace and Open Recent keep `act:`: an item with no
            // action is disabled in an auto-enabling menu, and through the
            // shell's `validateMenuItem` the parent dims only for a sheet.
            submenu.addItem(&item);
            if let Some(on_storyboard) = context {
                item.setAllowsKeyEquivalentWhenHidden(false);
                context_items.push((item, on_storyboard));
            }
            index += 1;
        }
        let top = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&crate::strings::apply(title)),
                None,
                &NSString::from_str(""),
            )
        };
        top.setSubmenu(Some(&submenu));
        root.addItem(&top);
        if let Some(on_storyboard) = menu::menu_context(title) {
            context_items.push((top, on_storyboard));
        }
        if title == "Help" {
            app.setHelpMenu(Some(&submenu));
        }
        if title == "Window" {
            app.setWindowsMenu(Some(&submenu));
        }
    }
    CONTEXT_MENUS.with(|menus| *menus.borrow_mut() = ContextMenus { storyboard: None, items: context_items });
    sync_context_menus();
    app.setMainMenu(Some(&root));
    // What the app adds to the bar (the viewer's View section) goes back in.
    MENUS_INSTALLED.with(|hooks| {
        for hook in hooks.borrow().iter() {
            hook();
        }
    });
}

thread_local! {
    static MENUS_INSTALLED: RefCell<Vec<Box<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}
/// Runs `hook` each time the menu bar is built again (a mod's words, a new
/// keymap), so items the app adds to it come back.
pub fn on_menus_installed(hook: Box<dyn Fn()>) {
    MENUS_INSTALLED.with(|hooks| hooks.borrow_mut().push(hook));
}
/// App name for unbundled dev runs. A bundle's Info.plist names the app; a bare
/// binary would otherwise show its executable name — or the launching
/// process's — in the menu bar. Must run before NSApplication finishes launching.
pub fn install_identity() {
    use objc2_foundation::{NSBundle, NSProcessInfo};
    let name = crate::menu::app_name();
    NSProcessInfo::processInfo().setProcessName(&NSString::from_str(name));
    let bundle = NSBundle::mainBundle();
    if let Some(info) = bundle.infoDictionary() {
        let key = NSString::from_str("CFBundleName");
        let named = info.objectForKey(&key).is_some_and(|v| {
            unsafe { Retained::cast_unchecked::<NSString>(v) }.to_string() == name
        });
        // The bundle dictionary is mutable in practice (unbundled executables get
        // a synthesised one); only touch it when it really is.
        let mutable: bool = unsafe {
            msg_send![&*info, isKindOfClass: objc2_foundation::NSMutableDictionary::<AnyObject, AnyObject>::class()]
        };
        if !named && mutable {
            unsafe {
                let _: () =
                    msg_send![&*info, setObject: &*NSString::from_str(name), forKey: &*key];
            }
        }
    }
}
/// Name of the accent colour asset the bundle declares (`NSAccentColorName`).
fn bundle_accent_name() -> Option<String> {
    let info = objc2_foundation::NSBundle::mainBundle().infoDictionary()?;
    let value = info.objectForKey(&NSString::from_str("NSAccentColorName"))?;
    Some(unsafe { Retained::cast_unchecked::<NSString>(value) }.to_string())
}
/// Powermove orange as a dynamic colour: `accent` of the light or dark scheme,
/// resolved for whichever appearance draws it.
pub fn accent_color() -> Retained<NSColor> {
    let light = Tokens::new(Scheme::Light, Accessibility::default())
        .colors
        .accent;
    let dark = Tokens::new(Scheme::Dark, Accessibility::default())
        .colors
        .accent;
    let (light, dark) = (native_color(light), native_color(dark));
    let provider = block2::RcBlock::new(
        move |appearance: std::ptr::NonNull<NSAppearance>| -> std::ptr::NonNull<NSColor> {
            let appearance = unsafe { appearance.as_ref() };
            let list = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
            let names = NSArray::from_slice(&list);
            let dark_match = appearance
                .bestMatchFromAppearancesWithNames(&names)
                .is_some_and(|n| n.to_string().contains("Dark"));
            // Both colours live as long as the block (captured).
            let color: &NSColor = if dark_match { &dark } else { &light };
            std::ptr::NonNull::from(color)
        },
    );
    unsafe { NSColor::colorWithName_dynamicProvider(None, &provider) }
}
/// The app's AccentColor is Powermove orange, so system controls (focus rings,
/// default buttons, switches, selection) never show the user's blue next to
/// our orange. A bundle does this with `NSAccentColorName` + the asset catalog
/// (`apps/native/bundle`); unbundled dev and test runs set the same colour on
/// NSApp at launch.
pub fn install_accent() -> bool {
    if bundle_accent_name().is_some() {
        return true;
    }
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let set = sel!(_setAccentColor:);
    let responds: bool = unsafe { msg_send![&*app, respondsToSelector: set] };
    if responds {
        let color = accent_color();
        unsafe {
            let _: () = msg_send![&*app, _setAccentColor: &*color];
        }
    }
    responds
}
/// The accent AppKit currently tints controls with, as 0xRRGGBB in sRGB for
/// the given scheme (tests and the perf gate check it is not system blue).
pub fn system_accent(scheme: Scheme) -> Option<u32> {
    let name = unsafe {
        if scheme == Scheme::Light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    let appearance = NSAppearance::appearanceNamed(name)?;
    let out = Cell::new(None);
    let block = block2::StackBlock::new(|| {
        let c = NSColor::controlAccentColor();
        if let Some(c) = c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()) {
            let ch = |v: f64| (v.clamp(0., 1.) * 255.).round() as u32;
            out.set(Some(
                (ch(c.redComponent()) << 16)
                    | (ch(c.greenComponent()) << 8)
                    | ch(c.blueComponent()),
            ));
        }
    });
    appearance.performAsCurrentDrawingAppearance(&block);
    out.get()
}

/// The window keys an agent's panel action registers under: a menu's own
/// window and the editor window it is a child of.
pub fn agent_menu_windows(window: &NSWindow) -> Vec<usize> {
    let mut keys = vec![window as *const NSWindow as usize];
    if let Some(parent) = window.parentWindow() {
        keys.push(Retained::as_ptr(&parent) as usize);
    }
    keys
}
/// Context-menu rows as `agent_menu` items (preorder, separators included).
fn menu_model(items: &[MenuEntry]) -> Vec<serde_json::Value> {
    items
        .iter()
        .map(|e| {
            serde_json::json!({"label": e.label, "enabled": e.enabled, "checked": e.checked,
                "children": menu_model(&e.children)})
        })
        .collect()
}
fn entry_at(items: &[MenuEntry], index: usize) -> Option<&MenuEntry> {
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
/// Rename, Show in Finder and Close Project, which closes to Home.
pub fn project_menu_entries(current: &str, recent: &[(String, String)]) -> Vec<MenuEntry> {
    project_menu_entries_with(current, recent, None)
}
/// A storyboard's page in the strip: its id names the file it shows.
const STORYBOARD_PAGE: &str = "storyboard:";
/// The storyboard's name in the bar, as accessibility finds it.
const STORYBOARD_TITLE: &str = "shell.toolbar.storyboard";
/// What Export's place reads while a storyboard shows.
const CREATE_PROJECT: &str = "Create Project";
/// A storyboard's name in the bar opens this menu: Rename (in place, as a
/// document's title renames in its title bar), Show in Finder, Duplicate,
/// and Move to Trash.
pub fn storyboard_menu_entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::item("Rename…", "renameStoryboard"),
        MenuEntry::item("Show in Finder", "revealStoryboard"),
        MenuEntry::item("Duplicate", "duplicateStoryboard"),
        MenuEntry::separator(),
        MenuEntry::item("Move to Trash", "trashStoryboard"),
    ]
}
/// A storyboard's cell in the tab strip opens its menu on a right-click,
/// as a project's tab does: the storyboard's items (each shows it first,
/// `storyboardPage:`), then Close Tab. `tag` is the cell's (`page_tag`).
fn storyboard_page_menu(tag: isize, target: &AnyObject, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for entry in storyboard_menu_entries() {
        if entry.label.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        }
        let item = named_item(mtm, &entry.label, &entry.command);
        unsafe {
            item.setAction(Some(sel!(storyboardPage:)));
            item.setTarget(Some(target));
        }
        item.setTag(tag);
        menu.addItem(&item);
    }
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let close = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Close Tab"),
            Some(sel!(closePage:)),
            &NSString::from_str(""),
        )
    };
    unsafe { close.setTarget(Some(target)) };
    close.setTag(tag);
    menu.addItem(&close);
    menu
}
/// The first view under `root`, depth first, that `wanted` picks.
fn descendant(root: &NSView, wanted: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    root.subviews()
        .iter()
        .find_map(|view| if wanted(&*view) { Some(view) } else { descendant(&view, wanted) })
}
/// Create Project in Export's place while a storyboard shows: the same
/// prominent accent button, for the storyboard's main job.
fn create_project_look(item: &NSToolbarItem, t: &Tokens) {
    let label = NSString::from_str(CREATE_PROJECT);
    item.setLabel(&label);
    item.setTitle(&label);
    item.setToolTip(Some(&NSString::from_str("Create a project from this storyboard")));
    item.setImage(Some(&toolbar_symbol("sparkles", CREATE_PROJECT, t)));
    unsafe { item.setAction(Some(sel!(createProject:))) };
}
/// Powermove's project menu, as `chrome.toolbar.projectMenu` items.
fn default_project_menu() -> Vec<serde_json::Value> {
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
                "revealInFinder" => ("Show in Finder", "revealProject"),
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
fn project_menu_chord(command: &str) -> Option<&'static str> {
    Some(match command {
        "projects" => "Command+P",
        "open" => "Command+O",
        "newProject" => "Command+Alt+N",
        "newWindow" => "Command+Shift+N",
        "closeTab" | "closeProject" => "Command+W",
        _ => return None,
    })
}
fn append_menu(menu: &NSMenu, items: &[MenuEntry], target: &AnyObject, mtm: MainThreadMarker) {
    for entry in items {
        if entry.label.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        }
        if entry.header {
            let title = NSString::from_str(&entry.label);
            let item: Retained<NSMenuItem> =
                unsafe { msg_send![objc2::class!(NSMenuItem), sectionHeaderWithTitle: &*title] };
            menu.addItem(&item);
            continue;
        }
        let item = named_item(mtm, &entry.label, &entry.command);
        if let Some(chord) = &entry.shortcut {
            let (key, flags) = menu::accelerator(chord);
            item.setKeyEquivalent(&NSString::from_str(&key));
            item.setKeyEquivalentModifierMask(NSEventModifierFlags(flags as _));
        }
        unsafe { item.setTarget(Some(target)) };
        item.setState(if entry.checked {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        item.setEnabled(entry.enabled);
        if !entry.children.is_empty() {
            let submenu = NSMenu::new(mtm);
            submenu.setAutoenablesItems(false);
            append_menu(&submenu, &entry.children, target, mtm);
            item.setSubmenu(Some(&submenu));
        }
        menu.addItem(&item);
    }
}

/// The viewer slot's AppKit side: a view whose picture is the engine's Metal
/// layer, first as the view's own backing layer, then (once the app gives it
/// a transform) under a clipping root that pans and zooms it.
pub mod viewer_slot {
    use objc2::{msg_send, runtime::AnyObject};
    use objc2_app_kit::NSView;
    /// Puts `content` under a clipping root in the viewer's ground colour,
    /// as the view's layer.
    pub fn clip(view: &NSView, content: &metal::MetalLayerRef, ground: u32) {
        let root = objc2_quartz_core::CALayer::new();
        root.setMasksToBounds(true);
        root.setBackgroundColor(Some(&super::native_color(ground).CGColor()));
        unsafe {
            let null: *const AnyObject = msg_send![objc2::class!(NSNull), null];
            let null = &*null;
            let keys = [
                objc2_foundation::NSString::from_str("sublayers"),
                objc2_foundation::NSString::from_str("hidden"),
                objc2_foundation::NSString::from_str("bounds"),
                objc2_foundation::NSString::from_str("position"),
                objc2_foundation::NSString::from_str("frame"),
                objc2_foundation::NSString::from_str("opacity"),
                objc2_foundation::NSString::from_str("onOrderIn"),
                objc2_foundation::NSString::from_str("onOrderOut"),
            ];
            let key_refs: Vec<&objc2_foundation::NSString> = keys.iter().map(|k| &**k).collect();
            let vals = vec![null; keys.len()];
            let actions = objc2_foundation::NSDictionary::<
                objc2_foundation::NSString,
                AnyObject,
            >::from_slices(&key_refs, &vals);
            let _: () = msg_send![&*root, setActions: &*actions];
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            let _: () = msg_send![view, setLayer: &*root];
            // The picture was the slot's layer until now and may carry its
            // rounded corners (`round`): the root clips the slot from here
            // on, so the picture keeps every pixel of its own corners.
            let picture = foreign_types::ForeignTypeRef::as_ptr(content) as *mut AnyObject;
            let _: () = msg_send![picture, setCornerRadius: 0f64];
            let _: () = msg_send![picture, setMasksToBounds: false];
            let _: () = msg_send![&*root, addSublayer: picture];
            objc2_quartz_core::CATransaction::commit();
        }
    }
    /// Masks the slot's layer (the Metal layer, or the clipping root over it)
    /// to continuous bottom-left and bottom-right corners of these radii:
    /// the compositor clips the picture, nothing is redrawn for it.
    pub fn round(view: &NSView, [left, right]: [f64; 2]) {
        use objc2_quartz_core::CACornerMask;
        let Some(layer) = view.layer() else { return };
        let mut corners = CACornerMask::empty();
        // A view's layer is y up: the bottom corners are its min-y ones.
        if left > 0. {
            corners |= CACornerMask::LayerMinXMinYCorner;
        }
        if right > 0. {
            corners |= CACornerMask::LayerMaxXMinYCorner;
        }
        layer.setCornerRadius(left.max(right));
        layer.setMaskedCorners(corners);
        layer.setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
        layer.setMasksToBounds(true);
    }
    /// Shows or hides the slot. Hiding a view hides its backing layer, and
    /// the content layer is that layer until it is clipped: a slot hidden
    /// before its first transform (a window that opened on Home) would keep
    /// its picture hidden under a shown root. Showing shows the content too.
    pub fn show(view: &NSView, content: &metal::MetalLayerRef, shown: bool) {
        view.setHidden(!shown);
        if shown {
            unsafe {
                let _: () = msg_send![foreign_types::ForeignTypeRef::as_ptr(content) as *mut AnyObject, setHidden: false];
            }
        }
    }
}

#[cfg(test)]
mod agent_menu_tests {
    use super::{MenuEntry, entry_at, menu_model};
    use crate::agent_menu;

    #[test]
    fn an_agent_picks_context_menu_rows_by_label_including_submenus() {
        let items = vec![
            MenuEntry::item("Rename", "layer:rename"),
            MenuEntry::separator(),
            MenuEntry::submenu(
                "Move to Dock",
                vec![
                    MenuEntry::item("Left", "dock:left"),
                    MenuEntry::item("Right", "dock:right"),
                ],
            ),
        ];
        for (want, command) in [
            ("Rename", "layer:rename"),
            ("Move to Dock ▸ Right", "dock:right"),
        ] {
            let scope = agent_menu::begin(11, Some(want.into()), || {});
            let choice = agent_menu::claim(&[11], &menu_model(&items)).unwrap();
            assert_eq!(entry_at(&items, choice.unwrap()).unwrap().command, command);
            drop(scope);
        }
    }
}

#[cfg(test)]
mod viewer_window_tests {
    use super::viewer_window;

    #[test]
    fn a_canvas_inside_its_slot_is_whole_and_centred() {
        let (frame, crop) = viewer_window([800., 600.], [640., 360.], 2., [0., 0.]);
        assert_eq!(crop, None);
        assert_eq!((frame.origin.x, frame.origin.y), (80., 120.));
        assert_eq!((frame.size.width, frame.size.height), (640., 360.));
    }

    #[test]
    fn a_fractional_fit_canvas_is_uncropped() {
        let slot = [1540.1, 880.];
        let zoom = slot[0] / 1920.;
        let canvas = [1920. * zoom, 1080. * zoom];
        let top = (slot[1] - canvas[1]) / 2.;
        assert_ne!((top + canvas[1]) - top, canvas[1]);
        let (_, crop) = viewer_window(slot, canvas, 2., [0., 0.]);
        assert_eq!(crop, None);
    }

    #[test]
    fn a_zoomed_canvas_draws_only_the_window_in_its_slot() {
        // 1920×1080 at 400 %, Retina, in an 800×600 pt slot.
        let (frame, crop) = viewer_window([800., 600.], [7680., 4320.], 2., [0., 0.]);
        assert_eq!((frame.origin.x, frame.origin.y), (0., 0.));
        assert_eq!((frame.size.width, frame.size.height), (800., 600.));
        let [x, y, cw, ch] = crop.unwrap();
        assert_eq!((cw, ch), (15360, 8640));
        assert_eq!((x, y), ((15360 - 1600) / 2, (8640 - 1200) / 2));
        // Wider than the slot only: the full height stays, centred across.
        let (frame, crop) = viewer_window([800., 600.], [1000.5, 300.], 2., [0., 0.]);
        assert_eq!((frame.size.width, frame.size.height), (800., 300.));
        assert_eq!(frame.origin.y, 150.);
        let [x, y, cw, ch] = crop.unwrap();
        assert_eq!((x, y, cw, ch), ((2001 - 1600) / 2, 0, 2001, 600));
    }

    #[test]
    fn a_panned_canvas_moves_its_layer_and_windows_what_leaves_the_slot() {
        // Pan is in points, y down; the layer frame is in AppKit's y-up space.
        let (frame, crop) = viewer_window([800., 600.], [640., 360.], 2., [50., 50.]);
        assert_eq!(crop, None);
        assert_eq!((frame.origin.x, frame.origin.y), (130., 70.));
        // Pushed past the right edge: only the part still in the slot renders.
        let (frame, crop) = viewer_window([800., 600.], [640., 360.], 2., [300., -200.]);
        assert_eq!((frame.origin.x, frame.size.width), (380., 420.));
        assert_eq!((frame.origin.y, frame.size.height), (320., 280.));
        assert_eq!(crop, Some([0, 160, 1280, 720]));
        // Zoomed and panned: the window follows the pan across the canvas.
        let (_, crop) = viewer_window([800., 600.], [7680., 4320.], 2., [-1000., 0.]);
        let [x, y, ..] = crop.unwrap();
        assert_eq!((x, y), ((15360 - 1600) / 2 + 2000, (8640 - 1200) / 2));
        // Panned wholly out: a sliver remains, still on its canvas.
        let (frame, crop) = viewer_window([800., 600.], [640., 360.], 2., [2000., 0.]);
        assert_eq!(frame.size.width, 1.);
        let [x, _, cw, _] = crop.unwrap();
        assert!(x + 2 <= cw);
    }
}

#[cfg(test)]
mod tab_layout_tests {
    /// A tab behind asking a question marks its tab: the strip redraws for
    /// the mark alone (it drew nothing new while only the mark changed).
    #[test]
    fn a_mark_alone_changes_what_the_strip_drew() {
        use super::{ATTENTION, Tab, attention_marks};
        let tab = |window: isize| Tab {
            window,
            title: "A".into(),
            edited: false,
            selected: window == 7,
            file: None,
        };
        let tabs = [tab(7), tab(9)];
        assert!(attention_marks(&tabs).is_empty());
        ATTENTION.with(|a| a.borrow_mut().insert(9));
        assert_eq!(attention_marks(&tabs), vec![9]);
        ATTENTION.with(|a| a.borrow_mut().remove(&9));
        assert!(attention_marks(&tabs).is_empty());
    }
    #[test]
    fn copies_that_would_read_alike_cut_at_the_end() {
        use super::{Tab, alike_ends, distinct_title, tab_label, tab_tooltip};
        let tab = |title: &str| Tab {
            window: 0,
            title: title.into(),
            edited: false,
            selected: false,
            file: None,
        };
        let tabs = [
            tab("Accept — Recovered — Native"),
            tab("Accept — Native"),
            tab("Paper"),
        ];
        assert!(alike_ends("Accept — Recovered — Native", &tabs));
        assert!(alike_ends("Accept — Native", &tabs));
        assert!(!alike_ends("Paper", &tabs));
        // The same name twice is not told apart by cutting: middle as ever.
        assert!(!alike_ends("Paper", &[tab("Paper"), tab("Paper")]));
        // What shows: each from the word where they part.
        assert_eq!(
            distinct_title("Accept — Recovered — Native", &tabs).as_deref(),
            Some("…Recovered — Native")
        );
        assert_eq!(
            distinct_title("Accept — Native", &tabs).as_deref(),
            Some("…Native")
        );
        assert_eq!(distinct_title("Paper", &tabs), None);
        // The same name twice: each leads with its file's name, or its
        // folder's when the file names match too; the tooltip says where.
        let twin = |window: isize, file: &str| Tab {
            window,
            title: "Run6 — Native — Native".into(),
            edited: false,
            selected: false,
            file: Some(file.into()),
        };
        let twins = [twin(1, "/p/a/Run6.pmv"), twin(2, "/p/b/Run6 copy.pmv")];
        assert_eq!(
            tab_label(&twins[1], &twins),
            ("Run6 copy · Run6 — Native — Native".into(), true)
        );
        let twins = [twin(1, "/p/a/Run6.pmv"), twin(2, "/p/b/Run6.pmv")];
        assert_eq!(tab_label(&twins[0], &twins).0, "a · Run6 — Native — Native");
        assert!(tab_tooltip(&twins[1]).ends_with("\n/p/b/Run6.pmv"));
        assert_eq!(tab_label(&tabs[2], &tabs), ("Paper".into(), false));
        // No files to tell them apart: the second says it is the second.
        let library = |window: isize| Tab {
            window,
            title: "Run6".into(),
            edited: false,
            selected: false,
            file: None,
        };
        let twins = [library(1), library(2)];
        assert_eq!(tab_tooltip(&twins[0]), "Run6\nLibrary");
        assert_eq!(tab_label(&twins[0], &twins).0, "Run6");
        assert_eq!(tab_label(&twins[1], &twins).0, "Run6 (2)");
        let runs = [
            tab("Accept - acceptance run eleven copy one - Native"),
            tab("Accept - acceptance run eleven copy two - Native"),
        ];
        assert_eq!(
            distinct_title(&runs[1].title, &runs).as_deref(),
            Some("…two - Native")
        );
    }
    /// A tab tells where its project is: the file's full path, or the
    /// library; its menu shows it (Finder or Home), copies the path, renames.
    #[test]
    fn a_tab_tells_where_its_project_is() {
        use crate::native::{Tab, tab_place_items, tab_tooltip};
        let tab = |file: Option<&str>| Tab {
            window: 1,
            title: "Paper".into(),
            edited: false,
            selected: true,
            file: file.map(str::to_owned),
        };
        assert_eq!(tab_tooltip(&tab(Some("/Users/someone/Movies/Paper.pmv"))), "Paper\n/Users/someone/Movies/Paper.pmv");
        assert_eq!(tab_tooltip(&tab(None)), "Paper\nLibrary");
        let labels = |file| tab_place_items(file).into_iter().map(|(l, _)| l).collect::<Vec<_>>();
        assert_eq!(labels(true), ["Show in Finder", "Copy Path", "Rename…"]);
        assert_eq!(labels(false), ["Show in Home", "Rename…"]);
    }

    #[test]
    fn a_hidden_pop_up_is_built_for_new_tokens_only_when_it_shows() {
        use super::{TokenChange, token_change};
        // Unchanged tokens never rebuild, however many windows report them.
        assert_eq!(token_change(true, false, false), TokenChange::Unchanged);
        assert_eq!(token_change(true, false, true), TokenChange::Unchanged);
        // Hidden: deferred to its next show; showing: now.
        assert_eq!(token_change(false, false, false), TokenChange::Later);
        assert_eq!(token_change(false, false, true), TokenChange::Now);
        // Deferred and still hidden: still deferred, then built on show.
        assert_eq!(token_change(true, true, false), TokenChange::Later);
        assert_eq!(token_change(true, true, true), TokenChange::Now);
    }
}
#[cfg(test)]
#[path = "agent_toolbar_tests.rs"]
mod agent_status_tests;
#[cfg(test)]
mod key_order_tests {
    use super::passes_straight;
    /// Return, Space and the arrows go straight to a focused control or
    /// divider, but never past the queue while text is being edited.
    #[test]
    fn keys_typed_into_text_never_skip_the_queue() {
        assert!(passes_straight("space", false, true, true, false, false));
        assert!(passes_straight("enter", false, false, false, false, true));
        // A clicked control leaves Space to the editor (play).
        assert!(!passes_straight("space", false, false, false, false, true));
        // Focus a click left in the viewer or on a layer: Space plays, the
        // arrows and Return stay with what has the focus.
        assert!(!passes_straight("space", false, true, false, false, false));
        assert!(passes_straight("up", false, true, false, false, false));
        assert!(passes_straight("enter", false, true, false, false, false));
        assert!(passes_straight("left", false, false, false, true, false));
        assert!(!passes_straight("a", false, true, true, false, false));
        for key in ["space", "enter", "up", "left"] {
            assert!(!passes_straight(key, true, true, true, true, true), "{key}");
        }
    }
}
/// The keys a control the pointer left the keyboard with keeps: Return and
/// the arrows. Space is the editor's (play), as in Electron, where only a
/// field types it.
fn control_keeps(chord: &str) -> bool {
    matches!(chord, "enter" | "up" | "down" | "left" | "right")
}
#[cfg(test)]
mod key_owner_tests {
    #[test]
    fn a_clicked_control_keeps_return_and_arrows_and_space_plays() {
        for chord in ["enter", "up", "down", "left", "right"] {
            assert!(super::control_keeps(chord), "{chord}");
        }
        for chord in ["space", "shift+space", "j", "k", "l", "home", "b"] {
            assert!(!super::control_keeps(chord), "{chord}");
        }
    }
}
/// A first responder that is no longer on screen: a view out of its window
/// or hidden (with a hidden ancestor), or the field editor of one.
/// A press in `window` that lands off the text view (or field) holding its
/// keyboard: anywhere in the editor's GPUI view, a native control, another
/// field (which then takes the keyboard itself, as AppKit gives it).
fn click_leaves_text(window: &NSWindow, gpui: &NSView, event: &NSEvent) -> bool {
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    unsafe {
        let mut text: *mut AnyObject = Retained::as_ptr(&responder) as *mut AnyObject;
        let is_text: bool = msg_send![&*text, isKindOfClass: NSText::class()];
        if !is_text {
            return false;
        }
        // A field's editor stands for its field.
        let editor: bool = msg_send![&*text, isFieldEditor];
        if editor {
            let delegate: *mut AnyObject = msg_send![&*text, delegate];
            if !delegate.is_null() {
                text = delegate;
            }
        }
        let Some(content) = window.contentView() else {
            return false;
        };
        let Some(hit) = content.hitTest(event.locationInWindow()) else {
            return true;
        };
        // On the text itself, its scroll view or its field: it keeps it.
        let mut view: Option<Retained<NSView>> = Some(hit);
        while let Some(v) = view {
            let p = Retained::as_ptr(&v) as *mut AnyObject;
            if p == text {
                return false;
            }
            if std::ptr::eq(Retained::as_ptr(&v), gpui) {
                return true;
            }
            if let Ok(scroll) = v.clone().downcast::<NSScrollView>()
                && scroll
                    .documentView()
                    .is_some_and(|d| Retained::as_ptr(&d) as *mut AnyObject == text)
            {
                return false;
            }
            view = v.superview();
        }
        true
    }
}
fn stray_responder(responder: &NSResponder) -> bool {
    unsafe {
        let mut view: *mut AnyObject = responder as *const NSResponder as *mut AnyObject;
        let text: bool = msg_send![&*view, isKindOfClass: NSTextView::class()];
        if text {
            let editor: bool = msg_send![&*view, isFieldEditor];
            if editor {
                let delegate: *mut AnyObject = msg_send![&*view, delegate];
                if !delegate.is_null() {
                    view = delegate;
                }
            }
        }
        let is_view: bool = msg_send![&*view, isKindOfClass: NSView::class()];
        if !is_view {
            return false;
        }
        let window: *mut AnyObject = msg_send![&*view, window];
        let hidden: bool = msg_send![&*view, isHiddenOrHasHiddenAncestor];
        window.is_null() || hidden
    }
}

#[cfg(test)]
mod sidebar_rect_tests {
    /// The sidebar's ground covers exactly the column the GPUI view leaves
    /// unpainted: no overlap with the painted ground (a darker double tint),
    /// no gap (the bare blur).
    #[test]
    fn the_sidebar_ground_is_exactly_the_unpainted_column() {
        assert_eq!(super::sidebar_rect(224., 900.), [0., 0., 224., 900.]);
    }
}

fn toolbar_click_command(command: &str, double_click: bool) -> &str {
    if command == "toolAnchor" && double_click {
        "centerAnchor"
    } else {
        command
    }
}

#[cfg(test)]
mod anchor_toolbar_tests {
    use super::toolbar_click_command;
    #[test]
    fn anchor_double_click_centres_anchor() {
        assert_eq!(toolbar_click_command("toolAnchor", true), "centerAnchor");
    }
    #[test]
    fn ordinary_tool_clicks_keep_selecting_tools() {
        assert_eq!(toolbar_click_command("toolAnchor", false), "toolAnchor");
        assert_eq!(toolbar_click_command("toolSelect", true), "toolSelect");
    }
}

fn popup_rect(r: NSRect) -> crate::layout::Rect {
    crate::layout::Rect {
        x: r.origin.x as f32,
        y: r.origin.y as f32,
        w: r.size.width as f32,
        h: r.size.height as f32,
    }
}

fn load_provider_state(path: Option<&Path>) -> BTreeMap<String, bool> {
    path.and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_provider_state(path: &Path, provider: &str, expanded: bool) -> std::io::Result<()> {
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

#[cfg(test)]
mod provider_state_tests {
    use super::*;

    #[test]
    fn provider_choices_round_trip_without_crossing_profiles() {
        let folder = std::env::temp_dir().join(format!("pm-model-menu-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let profile = folder.join("agent-model-sections.json");
        let other = folder.join("other-agent-model-sections.json");

        save_provider_state(&profile, "chatgpt", true).unwrap();
        save_provider_state(&profile, "claude", true).unwrap();
        save_provider_state(&profile, "chatgpt", false).unwrap();
        let saved = load_provider_state(Some(&profile));
        let isolated = load_provider_state(Some(&other));
        std::fs::remove_dir_all(&folder).unwrap();

        assert_eq!(saved, [("chatgpt".into(), false), ("claude".into(), true)].into());
        assert!(isolated.is_empty());
    }
}

fn load_palette_recents() -> Vec<String> {
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    defaults
        .stringForKey(&NSString::from_str("PowermovePaletteRecents"))
        .and_then(|value| serde_json::from_str::<Vec<String>>(&value.to_string()).ok())
        .map(|mut ids| {
            ids.truncate(8);
            ids
        })
        .unwrap_or_default()
}
fn save_palette_recent(recents: &mut Vec<String>, command: &str) {
    crate::transient::remember_command(recents, command);
    let value = NSString::from_str(&serde_json::to_string(recents).unwrap_or_default());
    // NSString is a property-list value accepted by NSUserDefaults.
    unsafe {
        objc2_foundation::NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&value), &NSString::from_str("PowermovePaletteRecents"));
    }
}

/// Viewer preferences share the shell's native application settings store.
pub fn viewer_preference(key: &str, default: bool) -> bool {
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(key);
    if defaults.objectForKey(&key).is_none() {
        default
    } else {
        defaults.boolForKey(&key)
    }
}
pub fn set_viewer_preference(key: &str, value: bool) {
    objc2_foundation::NSUserDefaults::standardUserDefaults()
        .setBool_forKey(value, &NSString::from_str(key));
}

#[cfg(test)]
mod cached_zoom_tests {
    use super::*;
    #[test]
    fn every_cached_layer_point_matches_the_live_overlay_during_zoom() {
        let slot = [940., 610.];
        let dimensions = [1920., 1080.];
        let old_zoom = 0.74;
        let old_pan = [37., -29.];
        let (mut cached, crop) = viewer_window(slot, dimensions.map(|d| d * old_zoom), 2., old_pan);
        let crop_origin = crop.map_or([0., 0.], |c| [c[0] as f64 / 2., c[1] as f64 / 2.]);
        if crop.is_some() {
            let top = (slot[1] - dimensions[1] * old_zoom) / 2. + old_pan[1] + crop_origin[1];
            cached.origin.x = (slot[0] - dimensions[0] * old_zoom) / 2. + old_pan[0] + crop_origin[0];
            cached.origin.y = slot[1] - top - cached.size.height;
        }
        // 410 vector/text layer positions, checked at every intermediate scale.
        for step in 0..100 {
            let zoom = old_zoom * (step as f64 * 0.008).exp();
            let ratio = zoom / old_zoom;
            let pan = [37. + step as f64 * 0.7, -29. - step as f64 * 0.3];
            let frame = cached_zoom_frame(cached, slot, ratio, old_pan, pan);
            for layer in 0..410 {
                let p = [(layer * 37 % 1920) as f64, (layer * 53 % 1080) as f64];
                let content = [
                    frame.origin.x + (p[0] * old_zoom - crop_origin[0]) * ratio,
                    slot[1] - frame.origin.y - frame.size.height + (p[1] * old_zoom - crop_origin[1]) * ratio,
                ];
                let overlay = [
                    (slot[0] - dimensions[0] * zoom) / 2. + pan[0] + p[0] * zoom,
                    (slot[1] - dimensions[1] * zoom) / 2. + pan[1] + p[1] * zoom,
                ];
                assert!((content[0] - overlay[0]).abs() < 1e-6);
                assert!((content[1] - overlay[1]).abs() < 1e-6);
            }
        }
    }
    #[test]
    fn cached_zoom_preserves_the_anchor_in_bottom_up_layer_coordinates() {
        let frame = NSRect::new(NSPoint::new(100., 80.), NSSize::new(400., 240.));
        // Cursor (200, 150) in a 600 × 400 slot, zoom 1 → 2.
        let next = cached_zoom_frame(frame, [600., 400.], 2., [0., 0.], [100., 50.]);
        assert_eq!(next.origin, NSPoint::new(0., -90.));
        assert_eq!(next.size, NSSize::new(800., 480.));
        assert!((next.origin.x + (200. - frame.origin.x) * 2. - 200.).abs() < 0.5);
        assert!((next.origin.y + (250. - frame.origin.y) * 2. - 250.).abs() < 0.5);
    }
    #[test]
    fn panning_a_cropped_layer_shifts_bottom_up_origin_without_scaling() {
        let slot = [940., 610.];
        let frame = NSRect::new(NSPoint::new(12., 34.), NSSize::new(900., 560.));
        let old_pan = [40., -20.];
        let pan = [115., 30.];
        let next = cached_zoom_frame(frame, slot, 1., old_pan, pan);
        assert_eq!(next.size, frame.size);
        // Top-down +dx shifts right (+x); top-down +dy shifts down (-y in bottom-up layer coords).
        assert!((next.origin.x - (frame.origin.x + 75.)).abs() < 1e-6);
        assert!((next.origin.y - (frame.origin.y - 50.)).abs() < 1e-6);
    }
    #[test]
    fn zooming_out_or_panning_a_cropped_layer_never_uses_a_cut_off_cached_raster() {
        let slot = [940., 610.];
        let dimensions = [1920., 1080.];
        let old_zoom = 1.6;
        let old_pan = [0., 0.];
        let (layer, crop) = viewer_window(slot, dimensions.map(|d| d * old_zoom), 2., old_pan);
        assert!(crop.is_some());
        let geom = |layer, crop| SlotGeometry {
            frame: NSRect::new(NSPoint::new(0., 0.), NSSize::new(slot[0], slot[1])),
            layer,
            scale: 2.,
            crop,
            corners: [0., 0.],
        };
        let cached = geom(layer, crop);

        // Zooming IN further keeps the cached slice covering the whole viewport.
        let zoom_in = 2.4;
        let (in_layer, in_crop) = viewer_window(slot, dimensions.map(|d| d * zoom_in), 2., old_pan);
        let in_frame = cached_zoom_frame(cached.layer, slot, zoom_in / old_zoom, old_pan, old_pan);
        assert!(cached_raster_covers(cached, in_frame, geom(in_layer, in_crop)));

        // Zooming OUT shrinks the cropped slice inside the target, exposing missing image.
        let zoom_out = 0.8;
        let (out_layer, out_crop) = viewer_window(slot, dimensions.map(|d| d * zoom_out), 2., old_pan);
        let out_frame = cached_zoom_frame(cached.layer, slot, zoom_out / old_zoom, old_pan, old_pan);
        assert!(!cached_raster_covers(cached, out_frame, geom(out_layer, out_crop)));

        // Panning past the cropped slice's edge exposes missing image.
        let pan = [120., 0.];
        let (pan_layer, pan_crop) = viewer_window(slot, dimensions.map(|d| d * old_zoom), 2., pan);
        let pan_frame = cached_zoom_frame(cached.layer, slot, 1., old_pan, pan);
        assert!(!cached_raster_covers(cached, pan_frame, geom(pan_layer, pan_crop)));

        // An uncropped layer holds the whole image, so zooming out still covers it.
        let fit_zoom = 0.4;
        let (fit_layer, fit_crop) = viewer_window(slot, dimensions.map(|d| d * fit_zoom), 2., old_pan);
        assert!(fit_crop.is_none());
        let fit_cached = geom(fit_layer, fit_crop);
        let smaller_zoom = 0.25;
        let (small_layer, small_crop) =
            viewer_window(slot, dimensions.map(|d| d * smaller_zoom), 2., old_pan);
        let small_frame =
            cached_zoom_frame(fit_cached.layer, slot, smaller_zoom / fit_zoom, old_pan, old_pan);
        assert!(cached_raster_covers(
            fit_cached,
            small_frame,
            geom(small_layer, small_crop)
        ));
    }
    #[test]
    fn revealed_cropped_staging_layer_aligns_with_continued_pan_and_zoom() {
        let slot = [940., 610.];
        let dimensions = [1920., 1080.];
        // Background staging layer rendered at 3.06× zoom and pan (20, -10).
        let sz = 3.06;
        let sp = [20., -10.];
        let (sg_layer, sg_crop) = viewer_window(slot, dimensions.map(|d| d * sz), 2., sp);
        let crop_origin = sg_crop.map_or([0., 0.], |c| [c[0] as f64 / 2., c[1] as f64 / 2.]);
        let mut sg_frame = sg_layer;
        if sg_crop.is_some() {
            let top = (slot[1] - dimensions[1] * sz) / 2. + sp[1] + crop_origin[1];
            sg_frame.origin.x = (slot[0] - dimensions[0] * sz) / 2. + sp[0] + crop_origin[0];
            sg_frame.origin.y = slot[1] - top - sg_frame.size.height;
        }
        // User continued panning while the background layer was rendering.
        let live_pan = [145., 62.];
        let revealed = cached_zoom_frame(sg_frame, slot, 1., sp, live_pan);
        // Every canvas point painted into the staging layer must land at the exact
        // same viewport coordinate as the live gizmo overlay (no jump or snap-back).
        for p in [[0., 0.], [960., 540.], [1280., 720.]] {
            let content = [
                revealed.origin.x + (p[0] * sz - crop_origin[0]),
                slot[1] - revealed.origin.y - revealed.size.height + (p[1] * sz - crop_origin[1]),
            ];
            let overlay = [
                (slot[0] - dimensions[0] * sz) / 2. + live_pan[0] + p[0] * sz,
                (slot[1] - dimensions[1] * sz) / 2. + live_pan[1] + p[1] * sz,
            ];
            assert!((content[0] - overlay[0]).abs() < 1e-6);
            assert!((content[1] - overlay[1]).abs() < 1e-6);
        }
    }
}

#[cfg(test)]
mod restore_tab_tests {
    /// A restored tab takes its place among the restored tabs already in its
    /// group (the front one opened early), whatever order they opened in.
    #[test]
    fn a_restored_tab_takes_its_own_place_in_the_strip() {
        // Leader 0, then the front tab (place 7) opened early.
        assert_eq!(super::tab_insert_index(&[Some(0), Some(7)], 1), Some(1));
        assert_eq!(super::tab_insert_index(&[Some(0), Some(1), Some(7)], 8), Some(3));
        assert_eq!(super::tab_insert_index(&[Some(0), Some(1), Some(7), Some(8)], 3), Some(2));
        // A tab there that was not restored: it joins at the end.
        assert_eq!(super::tab_insert_index(&[Some(0), None], 1), None);
    }
}

fn toolbar_top_inset(measured: f32, fullscreen: bool, has_toolbar: bool, m: &pm_design::Metrics) -> f32 {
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

#[cfg(test)]
#[test]
fn fullscreen_overlay_reserves_top_space_without_a_content_layout_inset() {
    let t = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
    let m = &t.metrics;
    assert_eq!(toolbar_top_inset(0., true, true, m), m.toolbar);
    assert_eq!(toolbar_top_inset(8., true, true, m), m.toolbar);
    assert_eq!(toolbar_top_inset(40., true, true, m), m.toolbar);
    assert_eq!(toolbar_top_inset(60., true, true, m), 60.);
    assert_eq!(toolbar_top_inset(0.5, true, false, m), m.dock_gap);
    assert_eq!(toolbar_top_inset(-1., false, false, m), 0.);
}

#[cfg(test)]
#[test]
fn toolbar_mods_restore_original_order_and_keep_settings_visible() {
    let mods = toolbar_mods(&[
        ExtensionToolbarMod {
            target: "SETTINGS".into(),
            hidden: Some(true),
            label: Some("Other".into()),
            ..Default::default()
        },
        ExtensionToolbarMod {
            target: "export".into(),
            label: Some("Deliver".into()),
            order: Some(0),
            ..Default::default()
        },
        ExtensionToolbarMod {
            target: "panelLibrary".into(),
            hidden: Some(true),
            ..Default::default()
        },
        ExtensionToolbarMod {
            target: "add".into(),
            tooltip: Some("Insert layer".into()),
            ..Default::default()
        },
    ]);
    assert_eq!(mods.len(), 3);
    assert_eq!(mods[0].label.as_deref(), Some("Deliver"));
    assert_eq!(mods[2].tooltip.as_deref(), Some("Insert layer"));
    assert!(toolbar_hidden(&mods, "panelLibrary"));
    assert!(!toolbar_hidden(&mods, "SETTINGS"));
    let order = toolbar_order(&mods);
    assert!(
        order.iter().position(|id| *id == "export").unwrap()
            < order.iter().position(|id| *id == "add").unwrap()
    );
    assert_eq!(order.last(), Some(&"settings"));
    assert!(settings_accelerator(&menu::accelerator(
        "CommandOrControl+,"
    )));

    let cleared = toolbar_mods(&[]);
    assert!(cleared.is_empty());
    assert_eq!(toolbar_order(&cleared), TOOLBAR_ORDER);
    assert!(!toolbar_hidden(&cleared, "panelLibrary"));
}

#[cfg(test)]
#[test]
fn resolve_toolbar_order_supports_spacers_custom_items_and_restores_default() {
    let default_present: Vec<String> = TOOLBAR_ORDER
        .iter()
        .copied()
        .filter(|id| !id.starts_with('\0'))
        .map(str::to_owned)
        .collect();

    // Default unmodified order matches TOOLBAR_ORDER.
    let unmodified = resolve_toolbar_order(None, &[], &[], &default_present);
    assert_eq!(
        unmodified.iter().map(String::as_str).collect::<Vec<_>>(),
        TOOLBAR_ORDER
    );

    // Custom order with explicit "space" and "flexibleSpace" entries.
    let custom = vec![
        "tools".into(),
        "space".into(),
        "add".into(),
        "flexibleSpace".into(),
        "title".into(),
        "settings".into(),
    ];
    let resolved = resolve_toolbar_order(Some(&custom), &[], &[], &default_present);
    assert_eq!(
        resolved,
        vec![
            "tools",
            SPACE,
            "add",
            FLEXIBLE,
            "title",
            "tasks",
            "agent",
            "export",
            "panelLibrary",
            "settings",
        ]
    );

    // Custom items parse both buttons and spacer objects/strings.
    let (buttons, spacers) = parse_control_custom_items(&[
        serde_json::json!("space"),
        serde_json::json!({ "type": "flexibleSpace", "zone": "trailing", "order": 1 }),
        serde_json::json!({ "id": "ext-btn", "label": "Run", "zone": "after-add", "order": 2 }),
        serde_json::json!({ "id": "icon-only-btn", "icon": "scissors", "zone": "after-add", "order": 3 }),
        serde_json::json!({ "id": "fallback-btn", "zone": "after-add", "order": 4 }),
    ]);
    assert_eq!(buttons.len(), 3);
    assert_eq!(buttons[0].id, "ext-btn");
    assert_eq!(buttons[0].label, "Run");
    assert_eq!(buttons[1].id, "icon-only-btn");
    assert_eq!(buttons[1].icon.as_deref(), Some("scissors"));
    assert_eq!(buttons[1].label, "");
    assert_eq!(buttons[2].id, "fallback-btn");
    assert_eq!(buttons[2].icon, None);
    assert_eq!(buttons[2].label, "fallback-btn");
    assert_eq!(spacers.len(), 2);
    assert_eq!(spacers[0].kind, ToolbarSpacerKind::Space);
    assert_eq!(spacers[0].zone, "after-add");
    assert_eq!(spacers[1].kind, ToolbarSpacerKind::FlexibleSpace);
    assert_eq!(spacers[1].zone, "trailing");

    let mut with_ext = default_present.clone();
    with_ext.push("extToolbar".into());
    let with_spacers = resolve_toolbar_order(None, &[], &spacers, &with_ext);
    let ext_pos = with_spacers.iter().position(|id| id == "extToolbar").unwrap();
    assert_eq!(with_spacers[ext_pos + 1], SPACE);
    let settings_pos = with_spacers.iter().position(|id| id == "settings").unwrap();
    assert_eq!(with_spacers[settings_pos - 1], FLEXIBLE);

    // Omitting "settings" in a custom order ALWAYS preserves "settings" at the trailing end.
    let without_settings = vec!["tools".into(), "add".into(), "export".into()];
    let preserved = resolve_toolbar_order(Some(&without_settings), &[], &[], &default_present);
    assert_eq!(preserved.last().map(String::as_str), Some("settings"));
}

#[cfg(test)]
mod project_menu_tests {
    use super::*;
    use crate::control_plane::ProjectMenuOverride;
    use serde_json::json;

    fn rows(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| if e.label.is_empty() { "—".into() } else { format!("{}={}", e.label, e.command) })
            .collect()
    }

    #[test]
    fn the_default_project_menu_is_unchanged() {
        let recent = vec![
            ("a".to_owned(), "Alpha".to_owned()),
            ("b".to_owned(), "Current".to_owned()),
        ];
        assert_eq!(
            rows(&project_menu_entries("Current", &recent)),
            [
                "Home=projects", "Open…=open", "New Project=newProject", "New Window=newWindow", "—",
                "Recent=", "Alpha=openRecentProject:a", "—",
                "Rename Project…=renameProject", "Show in Finder=revealProject", "—",
                "Close Project=closeProject",
            ]
        );
        // With no other recent project there is no Recent block and no doubled separator.
        assert_eq!(
            rows(&project_menu_entries("Current", &[])),
            [
                "Home=projects", "Open…=open", "New Project=newProject", "New Window=newWindow", "—",
                "Rename Project…=renameProject", "Show in Finder=revealProject", "—",
                "Close Project=closeProject",
            ]
        );
    }

    #[test]
    fn an_agent_menu_reorders_adds_and_trims_recent() {
        let recent: Vec<(String, String)> =
            (0..8).map(|i| (format!("p{i}"), format!("Project {i}"))).collect();
        let menu = ProjectMenuOverride {
            items: Some(vec![
                json!({"separator": true}),
                json!({"builtin": "projectSettings"}),
                json!({"label": "Toggle Snapping", "command": "timeline.toggleSnapping"}),
                json!({"separator": true}),
                json!({"separator": true}),
                json!({"builtin": "recent", "label": "Lately"}),
                json!({"label": "Sneaky", "command": "settings.open"}),
                json!({"builtin": "close", "label": "Close"}),
                json!({"separator": true}),
            ]),
            recent: None,
            recent_count: Some(2),
        };
        assert_eq!(
            rows(&project_menu_entries_with("Nope", &recent, Some(&menu))),
            [
                "Project Settings…=projectSettings", "Toggle Snapping=timeline.toggleSnapping", "—",
                "Lately=", "Project 0=openRecentProject:p0", "Project 1=openRecentProject:p1",
                "Close=closeProject",
            ],
            "no leading/doubled/trailing separators, recent trimmed, protected commands dropped"
        );
        let no_recent = ProjectMenuOverride { recent: Some(false), ..Default::default() };
        assert!(
            !rows(&project_menu_entries_with("Nope", &recent, Some(&no_recent))).iter().any(|r| r.starts_with("Recent")),
        );
    }
}
