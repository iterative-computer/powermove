//! The window's chrome where GPUI draws all of it: title bar, toolbar, menus
//! and the viewer's place. What it is told is the Mac's `Host`'s, word for
//! word, so the editor and the app speak to both alike.
use super::shared::*;
use crate::{
    OsWindow, OsWindowRef,
    layout::Rect,
    transient::{Choice, ComposerPicker},
};
use gpui::{prelude::*, *};
use pm_design::{Accessibility, ControlStyleRegistry, Tokens};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::{Rc, Weak},
};

mod menu_bar;
mod palette;
pub(crate) mod popup;
mod preferences;
mod viewer_slot;
pub use popup::{PopupAt, menu_overlay, popup, show_popup, show_popup_with_icons};
pub use preferences::{set_viewer_preference, viewer_preference};
pub use viewer_slot::ViewerPlace;

/// How two versions of a project are shown beside each other.
pub mod versions {
    pub use crate::native::version_rows::*;
}

/// An editor's window among the app's open ones.
struct Open {
    window: AnyWindowHandle,
    host: Weak<RefCell<Host>>,
    /// Its session's id, 0 before it has one.
    id: Rc<Cell<u64>>,
    sender: async_channel::Sender<Command>,
    active: Rc<Cell<bool>>,
    app: AsyncApp,
}
thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
    static QUIT_HOOK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    /// What Undo and Redo would undo in the project in front.
    static HISTORY: RefCell<[Option<String>; 2]> = const { RefCell::new([None, None]) };
    static EXTENSION_MENUS: RefCell<Vec<ExtensionMenuSection>> = const { RefCell::new(Vec::new()) };
}
/// The editor windows that are still there, the one in front first.
fn open<T>(of: impl Fn(&Open) -> Option<T>) -> Vec<T> {
    OPEN.with_borrow_mut(|open| {
        open.retain(|one| one.host.strong_count() > 0);
        let (front, rest): (Vec<_>, Vec<_>) = open.iter().partition(|one| one.active.get());
        front.into_iter().chain(rest).filter_map(of).collect()
    })
}

pub struct Host {
    pub window: OsWindow,
    sender: async_channel::Sender<Command>,
    /// For what a `&self` has to do to the window: see [`Host::later`].
    app: AsyncApp,
    pub viewer_rect: Rc<Cell<Option<Rect>>>,
    /// Where a custom interface's `<Viewer>` asks for the picture, claimed as
    /// the frame lays out: the built-in viewer has it while that shows.
    pub picture_slot: Cell<Option<Rect>>,
    /// Whether the last frame's picture stood in such a slot.
    pub picture_in_slot: Cell<bool>,
    /// The extension panel drawn as the whole window this frame.
    pub window_panel: RefCell<Option<String>>,
    /// The panels a custom interface has placed in itself (`<Panel>`).
    pub panel_slots: RefCell<Vec<PanelSlot>>,
    /// Studio 3D views: 1, 2 or 4 panes, all of them in `viewer_tiles`.
    pub viewer_split: Cell<u8>,
    pub viewer_tiles: Rc<RefCell<Vec<Rect>>>,
    /// Whether the viewer slot's bottom-left and bottom-right corners are its
    /// panel's.
    pub viewer_corners: Cell<[bool; 2]>,
    /// The part of the zoomed picture the slot shows, in its pixels.
    pub viewer_crop: Rc<Cell<Option<[u32; 4]>>>,
    viewer_transform: Option<([f64; 2], Option<f64>, [f64; 2])>,
    /// What the app draws under the panels (the picture) and over them (the
    /// playhead, the timecode).
    overlay: Option<(AnyView, AnyView)>,
    pub splitter_focus: bool,
    pub keyboard_control_focus: Cell<bool>,
    /// The keyboard moved the focus (Tab) since the last press of a button.
    pub keyboard_navigated: Cell<bool>,
    pub extension_toolbar_context: Cell<bool>,
    pub canvas_focus: Cell<bool>,
    pub studio_flying: Rc<Cell<bool>>,
    commenting: Cell<bool>,
    pub tokens: Tokens,
    /// The look the window shows (`Editor::apply_look`).
    pub look: crate::theme::Look,
    /// Commands contributed at runtime, listed in the palette after built-ins.
    pub contributed_choices: Vec<Choice>,
    /// Rectangles of panel bodies a native surface below GPUI draws.
    pub native_panels: Rc<RefCell<Vec<(String, Rect)>>>,
    pub native_panel_clips: Rc<RefCell<Vec<(String, Rect)>>>,
    pub native_panel_fades: Rc<RefCell<Vec<(String, [f64; 2])>>>,
    staged_native_panels: RefCell<Option<NativePanelGeometry>>,
    /// Restyles the window's web panels.
    pub native_style: Option<Rc<dyn Fn(&Tokens, &crate::theme::Look)>>,
    pub native_pending: Option<Rc<dyn Fn() -> bool>>,
    pub native_present: Option<Rc<dyn Fn(f64, f64) -> bool>>,
    /// The project this window showed when the app last ran, and whether
    /// windows come back at all.
    pub restored_project: Option<(String, bool)>,
    /// This window was in front when the app last ran (`front_restoring`).
    pub restored_front: bool,
    /// The pages open in this window's strip at the last quit.
    pub restored_pages: Vec<String>,
    /// The restored project's name as the window last showed it.
    pub restored_name: Option<String>,
    menu_state: RefCell<Option<MenuState>>,
    keys: menu_bar::Keys,
    /// The document's name and state line (`document_subtitle`).
    document: RefCell<(String, String)>,
    home: Cell<bool>,
    pages: RefCell<(Vec<(String, String)>, Option<usize>)>,
    agent_status: AgentStatus,
    agent_presence_generation: u64,
    id: Rc<Cell<u64>>,
    active: Rc<Cell<bool>>,
    /// The window as GPUI last had it (`follow`).
    bounds: Cell<Bounds<Pixels>>,
    fullscreen: Cell<bool>,
    scale: Cell<f32>,
    pointer: Cell<Point<Pixels>>,
}

impl Host {
    pub fn install(
        window: &mut Window,
        tokens: Tokens,
        cx: &mut App,
    ) -> (Rc<RefCell<Self>>, async_channel::Receiver<Command>) {
        let (sender, receiver) = async_channel::unbounded();
        let handle = window.window_handle();
        let (id, active) = (Rc::<Cell<u64>>::default(), Rc::<Cell<bool>>::default());
        let host = Rc::new(RefCell::new(Self {
            window: handle.into(),
            sender: sender.clone(),
            app: cx.to_async(),
            viewer_rect: Rc::default(),
            picture_slot: Cell::default(),
            picture_in_slot: Cell::default(),
            window_panel: RefCell::default(),
            panel_slots: RefCell::default(),
            viewer_split: Cell::new(1),
            viewer_tiles: Rc::default(),
            viewer_corners: Cell::default(),
            viewer_crop: Rc::default(),
            viewer_transform: None,
            overlay: None,
            splitter_focus: false,
            keyboard_control_focus: Cell::default(),
            keyboard_navigated: Cell::default(),
            extension_toolbar_context: Cell::default(),
            canvas_focus: Cell::default(),
            studio_flying: Rc::default(),
            commenting: Cell::default(),
            tokens,
            look: Default::default(),
            contributed_choices: vec![],
            native_panels: Rc::default(),
            native_panel_clips: Rc::default(),
            native_panel_fades: Rc::default(),
            staged_native_panels: RefCell::default(),
            native_style: None,
            native_pending: None,
            native_present: None,
            restored_project: None,
            restored_front: false,
            restored_pages: vec![],
            restored_name: None,
            menu_state: RefCell::default(),
            keys: Default::default(),
            document: RefCell::default(),
            home: Cell::default(),
            pages: RefCell::default(),
            agent_status: AgentStatus::default(),
            agent_presence_generation: 0,
            id: id.clone(),
            active: active.clone(),
            bounds: Cell::default(),
            fullscreen: Cell::default(),
            scale: Cell::new(1.),
            pointer: Cell::default(),
        }));
        host.borrow().follow(window);
        let one = Open { window: handle, host: Rc::downgrade(&host), id, sender, active, app: cx.to_async() };
        OPEN.with_borrow_mut(|open| open.push(one));
        (host, receiver)
    }
    /// Takes in where the window stands, for whoever asks without having it.
    /// Every frame says it, and every change of the window asks for a frame.
    fn follow(&self, window: &Window) {
        self.bounds.set(window.bounds());
        self.fullscreen.set(window.is_fullscreen());
        self.scale.set(window.scale_factor());
        self.active.set(window.is_window_active());
        self.pointer.set(window.mouse_position());
    }
    /// What the window shows: the editor's `content`, with the window's own
    /// bar, edges and menus around it.
    pub fn around(
        host: &Rc<RefCell<Self>>,
        content: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        host.borrow().follow(window);
        let (ground, overlay) = {
            let host = host.borrow();
            (host.tokens.ground().0, host.overlay.clone())
        };
        let (under, over) = overlay.unzip();
        let layer = |view: AnyView| div().absolute().size_full().child(view);
        div()
            .relative()
            .size_full()
            .bg(rgb(ground))
            .child(watch_button())
            .children(under.map(layer))
            .child(content)
            .children(over.map(layer))
            .child(menu_overlay(window, cx))
            .into_any_element()
    }
    /// Does `act` to the window once nobody has it: most callers hold the
    /// window, the editor or this host.
    fn later(&self, act: impl FnOnce(&mut Window, &mut App) + 'static) {
        later(&self.app, self.window.handle(), act);
    }
    /// The window's size in points, bar and all.
    pub fn size(&self) -> [f32; 2] {
        let size = self.bounds.get().size;
        [size.width.into(), size.height.into()]
    }
    /// Where the pointer was at the last frame, in the window's points.
    pub fn pointer(&self) -> (f32, f32) {
        let at = self.pointer.get();
        (at.x.into(), at.y.into())
    }
    /// How many pixels a point has on the window's screen.
    pub fn scale(&self) -> f32 {
        self.scale.get()
    }
    /// The picture and its box, under the panels, and what plays over them.
    /// Both stand in `content`'s coordinates.
    pub fn set_overlay(&mut self, under: AnyView, over: AnyView) {
        self.overlay = Some((under, over));
    }

    // The toolbar.

    pub fn apply_control_styles(&mut self, _registry: &ControlStyleRegistry) {}
    pub fn set_open_panels(&mut self, _open: BTreeSet<String>) {}
    pub fn set_export_progress(&mut self, _activity: Option<ExportActivity>) {}
    pub fn set_sync(&mut self, _status: Option<SyncStatus>) {}
    pub fn set_branch(&self, _name: Option<String>, _opens: bool) {}
    pub fn set_agent_launcher(&mut self, _snapshot: crate::agent_launcher::Snapshot) {}
    pub fn set_agent_button_context(&self, _has_project: bool, _panel_visible: bool) {}
    pub fn set_toolbar_declaration(&mut self, _declaration: Option<Vec<serde_json::Value>>) {}
    /// What of the toolbar shows after overrides, context and overflow.
    pub fn interface_toolbar_visibility(&self) -> BTreeMap<String, bool> {
        BTreeMap::new()
    }
    /// Where the toolbar's items stand, in window points.
    pub fn interface_toolbar_bounds(&self) -> BTreeMap<String, serde_json::Value> {
        BTreeMap::new()
    }
    pub fn set_extension_toolbar(&mut self, _items: &[ExtensionToolbarItem]) {}
    pub fn set_extension_toolbar_mods(&mut self, _mods: &[ExtensionToolbarMod]) {}
    pub fn set_toolbar_ink(&self, _alpha: f64) {}
    pub fn apply_toolbar_override(&mut self, _override: &crate::control_plane::ToolbarOverride) {}
    pub fn set_extension_add_items(&mut self, _entries: &[ExtensionAddMenuItem]) {}
    pub fn focus_toolbar(&self, _reverse: bool) -> bool {
        false
    }
    /// Checks the timeline's edit tool in the Select segment's menu.
    pub fn select_timeline_tool(&self, _tool: &str) {}
    pub fn select_tool(&self, _command: &str) {}
    pub fn set_shape_variant(&self, _variant: &str) {}
    pub fn set_task(&mut self, _status: Option<TaskStatus>) {}
    /// Nothing is dropped here as a promise: a dropped file is one.
    pub fn set_receiving_drops(&mut self, _pending: usize) {}
    /// How much of the window's top the bar takes.
    pub fn toolbar_inset(&self) -> f32 {
        self.tokens.metrics.toolbar
    }

    // The agent's marks.

    pub fn agent_effect_frames(&self) -> u64 {
        0
    }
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
        Some(self.agent_presence_generation)
    }
    pub fn agent_undo_pending(&self, document: Option<u64>, version: u64) -> bool {
        self.agent_presence_generation == version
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
        self.agent_presence_generation += 1;
        self.agent_status = status;
    }

    // The window, its title and its tabs.

    /// The canvas has the keyboard, not a control or a splitter.
    pub fn focus_canvas(&mut self) {
        self.keyboard_control_focus.set(false);
        self.splitter_focus = false;
        self.canvas_focus.set(true);
    }
    pub fn composition_canvas_focused(&self) -> bool {
        self.canvas_focus.get()
    }
    pub fn set_home_title(&self) {
        self.set_document_metadata("Home", "", false, None);
    }
    /// The project name the window shows, if it shows one (not Home, nor
    /// the untitled window before a project).
    pub fn shown_project_name(&self) -> Option<String> {
        let title = self.document.borrow().0.clone();
        (!title.is_empty() && title != "Untitled" && title != "Home").then_some(title)
    }
    /// Marks this window's tab while its project asks something.
    pub fn set_attention(&self, _on: bool) {}
    pub fn set_document_metadata(
        &self,
        title: &str,
        subtitle: &str,
        edited: bool,
        _path: Option<&Path>,
    ) {
        let next = (title.to_owned(), subtitle.to_owned());
        if self.document.replace(next.clone()) != next {
            self.later(move |window, _| {
                window.set_window_title(&next.0);
                window.set_window_edited(edited);
            });
            self.sync_tabs();
        }
    }
    pub fn document_title(&self) -> (String, String) {
        self.document.borrow().clone()
    }
    pub fn sync_tabs(&self) {}
    /// The pages open in the strip (id and title) and the one showing over
    /// the project.
    pub fn set_pages(&self, pages: Vec<(String, String)>, shown: Option<usize>) {
        let next = (pages, shown);
        if self.pages.replace(next.clone()) != next {
            // The session records which pages are open (a relaunch opens them).
            self.send_command("persistSession", vec![]);
        }
    }
    pub fn page_ids(&self) -> Vec<String> {
        self.pages.borrow().0.iter().map(|(id, _)| id.clone()).collect()
    }
    /// Home over the window: the document's own controls step aside.
    pub fn set_home(&self, home: bool) {
        self.home.set(home);
    }
    /// The width of the sidebar column under Home or the page showing.
    pub fn sidebar_width(&self) -> f32 {
        if self.pages.borrow().1.is_some() {
            self.tokens.metrics.settings_sidebar
        } else {
            self.tokens.metrics.sidebar
        }
    }
    pub fn update_tokens(&mut self, tokens: Tokens) {
        if let Some(update) = &self.native_style {
            update(&tokens, &self.look);
        }
        self.tokens = tokens;
        self.later(|window, _| window.refresh());
    }
    /// Where the window stands: left, top, width and height, in points.
    pub fn frame(&self) -> [f64; 4] {
        let Bounds { origin, size } = self.bounds.get();
        [origin.x, origin.y, size.width, size.height].map(|side| f64::from(f32::from(side)))
    }
    pub fn persist_other_tabs(&self) {}
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.get()
    }
    pub fn is_key(&self) -> bool {
        self.active.get()
    }
    pub fn set_window_id(&self, id: u64) {
        self.id.set(id);
    }
    /// This window's place in its tab group's strip (0 when alone).
    pub fn tab_index(&self) -> usize {
        0
    }
    pub fn tab_leader(&self) -> Option<u64> {
        None
    }
    /// The window's size when the app last ran. Where it stood is the
    /// desktop's to say.
    pub fn apply_frame(&self, frame: [f64; 4], fullscreen: bool) {
        let [_, _, w, h] = crate::session::sane_frame(frame);
        self.later(move |window, _| {
            window.resize(size(px(w as f32), px(h as f32)));
            if fullscreen && !window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        });
    }
    /// The desktop places a new window.
    pub fn cascade_from(&self, _from: [f64; 4]) {}
    pub fn join_tabs(&self, _leader: u64) {}
    /// How many windows share this one's tabs, and whether their strip shows.
    pub fn tab_info(&self) -> (usize, bool) {
        (1, false)
    }
    /// What the menus and the palette read of the editor.
    pub fn publish_menu_state(&self, state: &MenuState) {
        self.sync_tabs();
        if self.menu_state.borrow().as_ref() != Some(state) {
            *self.menu_state.borrow_mut() = Some(state.clone());
        }
    }
    /// Queues a command for this window's editor, as a menu row would.
    pub fn send_command(&self, name: &str, args: Vec<serde_json::Value>) {
        let _ = self.sender.try_send(Command { name: name.into(), args, token: None });
    }
    /// Carries out a command of the window's or the system's own. False when
    /// the editor has to.
    pub fn system(&self, name: &str) -> bool {
        match name {
            "quit" => quit(&self.app),
            "closeWindow" | "closeTab" => request_close(&self.window),
            "syncTabs" => self.sync_tabs(),
            _ => return false,
        }
        true
    }

    // Sheets and menus of the window's own.

    pub fn prompt_workspace_name(&self, _workspace: &str) {}
    pub fn edit_workspace_definition(&self, _json: &str) {}
    #[doc(hidden)]
    pub fn dismiss_transients(&self) {}
    /// The palette's rows as a menu of a field's choices.
    pub fn popup(&mut self, _field: bool) {}
    /// The menu under a control of ours (the font picker): `choices` under
    /// `anchor`, `page` rows at a time with their search field.
    #[allow(clippy::too_many_arguments)]
    pub fn open_menu(
        &mut self,
        _owner: Option<OsWindow>,
        _choices: Vec<Choice>,
        _anchor: Option<Rect>,
        _other_triggers: Vec<Rect>,
        _page: Option<usize>,
        _dismiss: Option<String>,
        _placeholder: &str,
        _composer: Option<(ComposerPicker, bool)>,
    ) {
    }
    /// The menu a composer opens as its owner types.
    pub fn open_typed_menu(
        &mut self,
        _owner: Option<OsWindow>,
        _choices: Vec<Choice>,
        _anchor: Option<Rect>,
        _dismiss: Option<String>,
        _placeholder: &str,
    ) {
    }
    pub fn open_add_menu(&mut self, _choices: Vec<Choice>, _anchor: Option<Rect>) {}
    pub fn set_model_picker_profile(&mut self, _profile: &Path) {}
    /// Replaces the open menu's rows in place. False when none is open.
    pub fn update_menu(&mut self, _choices: Vec<Choice>, _search: Option<bool>, _dismiss: Option<String>) -> bool {
        false
    }
    pub fn open_chooser(
        &mut self,
        _owner: Option<OsWindow>,
        _anchor: Rect,
        _spec: super::chooser_rows::Spec,
        _dismiss: Option<String>,
    ) {
    }
    pub fn update_chooser(&mut self, _spec: super::chooser_rows::Spec, _dismiss: Option<String>) -> bool {
        false
    }
    pub fn close_flowchart(&mut self) {}
    pub fn flowchart_open(&self) -> bool {
        false
    }
    pub fn toggle_flowchart(&mut self, _rows: Vec<FlowchartRow>, _document: u64) -> bool {
        false
    }
    pub fn show_versions(&mut self, _spec: super::version_rows::Spec) {}
    pub fn point_at_choice(&self) {}
    pub fn draw_versions_again(&self) {}
    pub fn versions_open(&self) -> bool {
        false
    }
    pub fn close_versions(&mut self) {}
    /// The Comment tool is in hand or not, and whether a comment is open.
    pub fn set_commenting(&self, on: bool, _writing: bool) {
        self.commenting.set(on);
    }
    pub fn commenting(&self) -> bool {
        self.commenting.get()
    }

    // Native panels.

    pub(crate) fn stage_native_panels(&self, geometry: &NativePanelGeometry) {
        let changed = geometry.bodies != *self.native_panels.borrow()
            || geometry.clips != *self.native_panel_clips.borrow()
            || geometry.fades != *self.native_panel_fades.borrow();
        self.staged_native_panels.replace(changed.then(|| geometry.clone()));
    }
    /// Commit staged native panel geometry and run `native_present`; whether
    /// anything moved.
    pub fn sync_native_panels(&mut self) -> bool {
        let panels = self.staged_native_panels.get_mut().take();
        let panels_moved = panels.is_some();
        if let Some(panels) = panels {
            self.native_panels.replace(panels.bodies);
            self.native_panel_clips.replace(panels.clips);
            self.native_panel_fades.replace(panels.fades);
        }
        let [w, h] = self.size().map(f64::from);
        let native = self.native_present.as_ref().is_some_and(|present| present(w, h));
        panels_moved || native
    }

    // Design reviews of the Mac's views.

    pub fn review_resize(&self, dw: f64, dh: f64) {
        let [w, h] = self.size();
        self.later(move |window, _| window.resize(size(px(w + dw as f32), px(h + dh as f32))));
    }
    pub fn review_popup(&self, _action: &str, _value: &str) {}
    pub fn review_tab(&self, _action: &str, _index: usize) {}
    pub fn review_tool_menu(&self, _segment: isize) {}
    pub fn view_tree(&self) -> String {
        String::new()
    }
}

/// Tells the launch side when the left button goes down and comes up over the
/// window, whoever takes the press.
fn watch_button() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &MouseDownEvent, phase, _, _| {
                if phase.capture() && event.button == MouseButton::Left {
                    crate::launch::note_button(true);
                }
            });
            window.on_mouse_event(|event: &MouseUpEvent, phase, _, _| {
                if phase.capture() && event.button == MouseButton::Left {
                    crate::launch::note_button(false);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

// The app's side: windows, menus and quitting.

/// What the desktop asks of an interface: nothing it says yet is heard, only
/// the app's own settings and, in development builds, the ones a review
/// forces (`PM_NATIVE_ACCESSIBILITY`).
pub fn settings() -> Accessibility {
    let forced = if cfg!(debug_assertions) {
        std::env::var("PM_NATIVE_ACCESSIBILITY").unwrap_or_default()
    } else {
        String::new()
    };
    let on = |name: &str| forced.split(',').any(|one| one.trim() == name);
    Accessibility {
        reduce_transparency: on("reduce-transparency"),
        increase_contrast: on("increase-contrast"),
        reduce_motion: on("reduce-motion") || reduce_interface_motion(),
    }
}
/// The desktop has no accent of its own to follow.
pub fn system_accent(_scheme: pm_design::Scheme) -> Option<u32> {
    None
}
/// There is no menu bar to build: a window's menus are made as they open.
pub fn install_menus() {}
pub fn on_menus_installed(_hook: Box<dyn Fn()>) {}
pub fn set_extension_menus(sections: &[ExtensionMenuSection]) {
    EXTENSION_MENUS.with_borrow_mut(|menus| *menus = sections.to_vec());
}
/// The names Undo and Redo go by; None greys them out.
pub fn history_titles(undo: Option<&str>, redo: Option<&str>) {
    HISTORY.set([undo.map(str::to_owned), redo.map(str::to_owned)]);
}
/// Sends the editor in front the menu row `name`, its arguments after slashes.
pub fn send_menu_command(name: &str) {
    let mut parts = name.split('/');
    let command = Command {
        name: parts.next().unwrap_or_default().into(),
        args: parts.map(serde_json::Value::from).collect(),
        token: None,
    };
    if let Some(sender) = open(|one| one.active.get().then(|| one.sender.clone())).first() {
        let _ = sender.try_send(command);
    }
}
/// A command the shell carries out inside the key press that asked for it.
pub fn opens_in_place(command: &str) -> bool {
    command == "palette"
}
/// Quitting asks `hook` from now on (the quit coordinator).
pub fn set_quit_hook(hook: impl Fn() + 'static) {
    QUIT_HOOK.set(Some(Rc::new(hook)));
}
fn quit(app: &AsyncApp) {
    match QUIT_HOOK.with_borrow(Clone::clone) {
        Some(hook) => hook(),
        None => app.spawn(async move |cx| cx.update(|cx| cx.quit())).detach(),
    }
}
/// The window a sheet covers, and the sheet: what holds a quit.
pub fn quit_blocker_window() -> Option<(OsWindow, OsWindow)> {
    None
}
/// Does `act` to `window` once nobody has it.
fn later(app: &AsyncApp, window: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut App) + 'static) {
    app.spawn(async move |cx| {
        let _ = window.update(cx, |_, window, cx| act(window, cx));
    })
    .detach();
}
/// As [`later`], for an editor window whose host may be in use.
fn in_window(window: &OsWindowRef, act: impl FnOnce(&mut Window, &mut App) + 'static) {
    if let Some(app) = open(|one| (one.window == window.handle()).then(|| one.app.clone())).first() {
        later(app, window.handle(), act);
    }
}
/// Brings `window` forward to be answered.
pub fn bring_forward(window: &OsWindowRef) {
    in_window(window, |window, _| window.activate());
}
pub fn show_in_tab_group(window: &OsWindowRef) {
    bring_forward(window);
}
/// Asks `window` to close, as its close button does.
pub fn request_close(window: &OsWindowRef) {
    in_window(window, |window, cx| window.request_close(cx));
}
pub fn apply_tabs_mode(_tabs: bool) {}
pub fn editor_window_tabbing(_window: &OsWindowRef) {}
/// The session id of the editor window in front, if one is.
pub fn front_window_id() -> Option<u64> {
    open(|one| one.active.get().then(|| one.id.get())).first().copied()
}
/// The session ids of the editor windows open now.
pub fn live_window_ids() -> Vec<u64> {
    open(|one| Some(one.id.get()).filter(|id| *id != 0))
}
/// Whether the person can see `window`'s content, as far as the desktop says.
pub fn window_shown(_window: &OsWindowRef) -> bool {
    true
}
pub fn restore_tab_index(_window: &OsWindowRef, _index: usize) {}
pub(crate) fn join_restored_tab(_leader: u64, _member: u64) {}
/// After a relaunch: the window that was in front comes forward.
pub fn bring_session_window(id: u64) {
    if let Some(window) = open(|one| (one.id.get() == id).then_some(one.window)).first() {
        bring_forward(&(*window).into());
    }
}
/// The frame of the editor window in front, for the next one.
pub fn editor_frame() -> Option<[f64; 4]> {
    None
}
/// Keys held for the text being edited reach it at once here.
pub fn flush_typing() {}
pub fn check_view3d(_on: &dyn Fn(&str, &str) -> bool) {}
pub fn agent_menu_windows(_window: &OsWindowRef) -> Vec<usize> {
    vec![]
}

// What a window of the app's own stands on: each paints its ground itself.

pub fn window_backdrop(_window: &Window, _tokens: &Tokens) {}
pub fn settings_family_chrome(_window: &Window, _tokens: &Tokens, _sidebar: f32) {}
pub fn popover_frame(_window: &Window, _tokens: &Tokens) {}
/// Gives a sheet a new content height, its top staying where it is.
pub fn resize_from_top(window: &Window, height: f32, _tallest: f32, cx: &mut App) {
    let (handle, width) = (window.window_handle(), window.viewport_size().width);
    cx.spawn(async move |cx| {
        let _ = handle.update(cx, |_, window, _| window.resize(size(width, px(height))));
    })
    .detach();
}
