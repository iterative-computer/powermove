//! The window's chrome where GPUI draws all of it: title bar, toolbar, menus
//! and the viewer's place. What it is told is the Mac's `Host`'s, word for
//! word, so the editor and the app speak to both alike.
use super::shared::*;
use crate::{
    OsWindow, OsWindowRef,
    layout::Rect,
    synthetic_click::{Clicked, fired, refuses},
    transient::Choice,
};
use gpui::{prelude::*, *};
use pm_design::{Accessibility, ControlStyleRegistry, Tokens};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::{Rc, Weak},
};

#[cfg(test)]
mod bar_tests;
mod changes;
mod chooser;
mod menu_bar;
mod mounts;
pub mod note_card;
pub mod note_switch;
mod palette;
pub(crate) mod popup;
pub(crate) mod preferences;
mod side_window;
mod strip;
mod tabs;
mod title_bar;
mod toolbar;
mod viewer_slot;
pub use changes::film::FilmSides;
pub(crate) use popup::{refresh_choices, show_choices};
pub(crate) use side_window::{buttons_reach, frame as side_window_frame};
pub use popup::{PopupAt, is_open as menu_open, menu_overlay, popup, show_popup, show_popup_with_icons};
pub use preferences::{set_viewer_preference, viewer_preference};
pub use viewer_slot::ViewerPlace;

/// How two versions of a project are shown beside each other.
pub mod versions {
    pub use crate::native::version_rows::*;
    /// How wide the stretch both of a clip are shown on is, in points, and one
    /// frame of a video in it; and the longer side of a frame of the
    /// composition, in pixels of a sharp screen.
    pub fn room(_: f64) -> ((f64, f64), u32) {
        super::changes::room()
    }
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
/// The shadow's room around a window that floats, and how far into it and into
/// the window its edges can be taken to resize it.
const MARGIN: f32 = 40.;
const REACH: [f32; 2] = [10., 4.];
/// Along an edge from a corner, where the corner is meant.
const CORNER: f32 = 18.;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}
/// The window has the keyboard, as far as it last drew. A tab behind another
/// draws no more and may still think so.
fn in_front(window: AnyWindowHandle, active: &Cell<bool>) -> bool {
    let number = tabs::number(window);
    active.get() && tabs::group_of(number).front == number
}
/// The editor windows that are still there, the one in front first.
fn open<T>(of: impl Fn(&Open) -> Option<T>) -> Vec<T> {
    OPEN.with_borrow_mut(|open| {
        open.retain(|one| one.host.strong_count() > 0);
        let (front, rest): (Vec<_>, Vec<_>) = open.iter().partition(|one| in_front(one.window, &one.active));
        front.into_iter().chain(rest).filter_map(of).collect()
    })
}

/// Tokens as light or dark as `window` shows itself, which its person, an
/// agent or an extension may have set apart from the system.
fn tokens_in(window: &Window) -> Tokens {
    let window = window.window_handle();
    let shown = open(|one| Some(one.host.upgrade().filter(|_| one.window == window)?.try_borrow().ok()?.tokens.scheme));
    shown.first().map_or_else(crate::tokens, |scheme| crate::theme::tokens(*scheme, crate::native::settings()))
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
    pub(super) comment_ground: super::comment_ground::CommentGround,
    pub tokens: Tokens,
    /// The look the window shows (`Editor::apply_look`).
    pub look: crate::theme::Look,
    /// Commands contributed at runtime, listed in the palette after built-ins.
    pub contributed_choices: Vec<Choice>,
    /// Rectangles of panel bodies a native surface below GPUI draws.
    pub native_panels: Rc<RefCell<Vec<(String, Rect)>>>,
    pub native_panel_clips: Rc<RefCell<Vec<(String, Rect)>>>,
    pub native_panel_fades: Rc<RefCell<Vec<(String, [f64; 2])>>>,
    pub(super) staged_native_panels: RefCell<Option<NativePanelGeometry>>,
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
    /// The bar, and what its tools were told.
    chrome: Option<Entity<title_bar::Chrome>>,
    standing: title_bar::Standing,
    /// What a push sends, a pull brings, the branches and the history.
    changes: Option<Entity<changes::Panel>>,
    changes_told: Rc<changes::Told>,
    bar: RefCell<toolbar::Bar>,
    /// A frame of the bar is asked for and not drawn yet.
    stale: Rc<Cell<bool>>,
    ink: Cell<f64>,
    controls: ControlStyleRegistry,
    /// The document's name and state line (`document_subtitle`).
    pub(super) document: RefCell<(String, String)>,
    edited: Cell<bool>,
    file: RefCell<Option<String>>,
    attention: Cell<bool>,
    home: Cell<bool>,
    pub(super) pages: RefCell<(Vec<(String, String)>, Option<usize>)>,
    pub(super) agent_status: AgentStatus,
    pub(super) agent_presence_generation: Cell<u64>,
    id: Rc<Cell<u64>>,
    active: Rc<Cell<bool>>,
    /// The window as GPUI last had it (`follow`).
    bounds: Cell<Bounds<Pixels>>,
    /// Where it stood before it was made to fill the screen, or stands now.
    plain: Cell<Bounds<Pixels>>,
    fullscreen: Cell<bool>,
    maximized: Cell<bool>,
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
            comment_ground: Default::default(),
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
            chrome: None,
            standing: Default::default(),
            changes: None,
            changes_told: Rc::default(),
            bar: RefCell::default(),
            stale: Rc::default(),
            ink: Cell::new(1.),
            controls: ControlStyleRegistry::default(),
            document: RefCell::default(),
            edited: Cell::default(),
            file: RefCell::default(),
            attention: Cell::default(),
            home: Cell::default(),
            pages: RefCell::default(),
            agent_status: AgentStatus::default(),
            agent_presence_generation: Cell::new(0),
            id: id.clone(),
            active: active.clone(),
            bounds: Cell::default(),
            plain: Cell::default(),
            maximized: Cell::default(),
            fullscreen: Cell::default(),
            scale: Cell::new(1.),
            pointer: Cell::default(),
        }));
        if matches!(window.window_decorations(), Decorations::Client { .. }) {
            window.set_outer_margin(px(MARGIN), px(REACH[0]));
        }
        host.borrow().follow(window);
        let one = Open { window: handle, host: Rc::downgrade(&host), id, sender, active, app: cx.to_async() };
        OPEN.with_borrow_mut(|open| open.push(one));
        tabs::opened(tabs::number(handle));
        let (weak, standing) = (Rc::downgrade(&host), host.borrow().standing.clone());
        let chrome = cx.new(|cx| title_bar::Chrome::new(weak, standing, window, cx));
        let changes = {
            let host = host.borrow();
            let (sender, told, bar, tokens) = (host.sender.clone(), host.changes_told.clone(), chrome.downgrade(), host.tokens.clone());
            cx.new(|cx| changes::Panel::new(sender, told, bar, tokens, window, cx))
        };
        host.borrow_mut().changes = Some(changes);
        host.borrow_mut().chrome = Some(chrome);
        (host, receiver)
    }
    /// Takes in where the window stands, for whoever asks without having it.
    /// Every frame says it, and every change of the window asks for a frame.
    fn follow(&self, window: &Window) {
        self.bounds.set(window.bounds());
        self.fullscreen.set(window.is_fullscreen());
        self.maximized.set(window.is_maximized());
        if !self.fullscreen.get() && !self.maximized.get() {
            self.plain.set(window.bounds());
        }
        self.scale.set(window.scale_factor());
        self.active.set(window.is_window_active());
        self.pointer.set(window.mouse_position());
    }
    /// What the window shows: the editor's `content`, with the window's own
    /// bar, edges and menus around it. `back` has the keyboard when nothing
    /// else does.
    pub fn around(
        host: &Rc<RefCell<Self>>,
        content: AnyElement,
        back: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        // Another window has the keyboard: it hears the keys come up.
        if host.borrow().active.get() && !window.is_window_active() {
            menu_bar::release_all(&mut host.borrow_mut());
        }
        let (ground, overlay, chrome, tokens, aside, ink) = {
            let host = host.borrow();
            host.follow(window);
            let chrome = host.chrome.clone();
            let ink = host.ink.get() as f32;
            (host.tokens.ground().0, host.overlay.clone(), chrome, host.tokens.clone(), host.aside(), ink)
        };
        // Home stays alive behind a project. Its focused control can leave
        // the tree while the window still has its handle and keys go nowhere.
        window.use_keyed_state("editor-focus-fallback", cx, |window, cx| {
            let back = back.clone();
            cx.on_focus_lost(window, move |_, window, cx| {
                if !window.has_active_prompt() {
                    // An explicit blur ends editing. Focusing a field's wrapper
                    // opens it again. Only restore an ancestor for a stale handle.
                    let target = window.focused(cx)
                        .and_then(|_| window.focus_lost_restore_target(cx))
                        .unwrap_or_else(|| back.clone());
                    window.focus(&target, cx);
                }
            })
        });
        if window.focused(cx).is_none() {
            let back = back.clone();
            window.defer(cx, move |window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&back, cx);
                }
            });
        }
        let (under, over) = overlay.unzip();
        // Without a place of its own it would stand below the content.
        let layer = |view: AnyView| div().absolute().inset_0().child(view);
        let tiling = window_tiling(window);
        let corners = window_corners(&tokens, tiling, window);
        let rounded = |mut d: Div| {
            d.style().corner_radii = CornersRefinement {
                top_left: Some(corners.top_left.into()),
                top_right: Some(corners.top_right.into()),
                bottom_right: Some(corners.bottom_right.into()),
                bottom_left: Some(corners.bottom_left.into()),
            };
            d
        };
        // Home and the pages stand on every window's ground, their sidebar's
        // column the bar's.
        let ground = if aside { crate::theme::window_tokens(&tokens).ground().0 } else { ground };
        let bar = chrome.clone().map(|chrome| {
            let height = px(title_bar::height(&tokens));
            let place = div().absolute().top_0().left_0().w_full().h(height).style().clone();
            div().absolute().inset_0().when(ink < 1., |d| d.opacity(ink)).child(AnyView::from(chrome).cached(place))
        });
        // The viewer stands where this frame puts it: known once it is painted.
        let surround = (!aside).then(|| host.borrow().viewer_rect.clone()).map(|rect| {
            let color = rgb(tokens.colors.viewer);
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    if let Some(r) = rect.get() {
                        let at = Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)));
                        window.paint_quad(fill(at, color));
                    }
                },
            )
            .absolute()
            .inset_0()
        });
        let inside = rounded(div())
            .absolute()
            .inset_0()
            .overflow_hidden()
            .children(surround)
            .children(under.map(layer))
            .child(content)
            .children(over.map(layer))
            .children(bar);
        let (keys, ups, back) = (host.clone(), host.clone(), back.clone());
        div()
            .relative()
            .size_full()
            .capture_key_down(move |event, window, cx| {
                if Self::key_down(&keys, event, &back, window, cx) {
                    cx.stop_propagation();
                }
            })
            .capture_key_up(move |event, window, cx| {
                if menu_bar::key_up(&ups, event, window, cx) {
                    cx.stop_propagation();
                }
            })
            .child(rounded(div()).absolute().inset_0().bg(rgb(ground)).when(
                tiling != Tiling::tiled(),
                |d| d.shadow(window_shadow(&tokens, window.is_window_active())),
            ))
            .child(watch_button(host))
            .child(inside)
            .children(edges(tiling, window))
            .children(host.borrow().changes.clone().map(|changes| deferred(changes).priority(900usize)))
            .child(menu_overlay(window, cx))
            .into_any_element()
    }
    /// A key, before whatever has the keyboard hears it: an open menu's, the
    /// bar's own, the tabs', then the window's shortcuts.
    fn key_down(
        host: &Rc<RefCell<Self>>,
        event: &KeyDownEvent,
        back: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if !popup::is_open(window) {
            let changes = host.borrow().changes.clone();
            if changes.is_some_and(|changes| changes.update(cx, |changes, cx| changes.key(event, window, cx))) {
                return true;
            }
            let chrome = host.borrow().chrome.clone();
            if chrome.is_some_and(|c| c.update(cx, |c, cx| c.key(event, back, window, cx)))
                || tabs::key_down(host, event, cx)
            {
                return true;
            }
            // Return and Space press the control they are on.
            let on_bar = host.borrow().chrome.as_ref().is_some_and(|c| c.read(cx).focused(window).is_some());
            if on_bar && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                return false;
            }
            let field = window.context_stack().iter().any(|c| c.contains("TextField"));
            if !window.has_active_prompt() && !host.borrow().keys.recording {
                // Nothing in the window has the keyboard: Tab starts at the bar.
                let m = event.keystroke.modifiers;
                if event.keystroke.key == "tab"
                    && !(m.control || m.alt || m.platform)
                    && window.focused(cx).is_none_or(|focus| focus == *back)
                    && !host.borrow().canvas_takes_tab(m.shift)
                    && host.borrow().focus_toolbar(m.shift)
                {
                    host.borrow().keyboard_navigated.set(true);
                    return true;
                }
                if let Some((command, args)) = host.borrow().moves_on(event, field, on_bar) {
                    host.borrow().keyboard_navigated.set(true);
                    host.borrow().send_command(command, args);
                    return true;
                }
                if !field && host.borrow().control_keeps(event) {
                    return false;
                }
            }
        }
        menu_bar::key_down(host, event, window, cx)
    }
    /// Tab goes to the next control, through the bar too, and Ctrl+F6 to the
    /// next panel; Ctrl+Tab as well when there is no other tab. A field and
    /// the canvas have their own use for Tab.
    fn moves_on(
        &self,
        event: &KeyDownEvent,
        field: bool,
        on_bar: bool,
    ) -> Option<(&'static str, Vec<serde_json::Value>)> {
        let m = event.keystroke.modifiers;
        if m.alt || m.platform {
            return None;
        }
        match (event.keystroke.key.as_str(), m.control) {
            ("tab" | "f6", true) if m.shift => Some(("shellPanelPrevious", vec![])),
            ("tab" | "f6", true) => Some(("shellPanelNext", vec![])),
            ("tab", false) if field => None,
            ("tab", false) if !on_bar && self.canvas_takes_tab(m.shift) => None,
            ("tab", false) if m.shift => Some(("shellFocusPrevious", vec![on_bar.into()])),
            ("tab", false) => Some(("shellFocusNext", vec![on_bar.into()])),
            _ => None,
        }
    }
    /// On the canvas Tab goes through what is there, backwards only from one
    /// point of a path to the last.
    fn canvas_takes_tab(&self, reverse: bool) -> bool {
        let points = || matches!(self.bar.borrow().tool.as_str(), "toolEditPoints" | "toolBend" | "toolCut");
        self.composition_canvas_focused() && (!reverse || points())
    }
    /// Return and the arrows are the focused control's, and Space when Tab
    /// went to it; after a click Space still plays.
    fn control_keeps(&self, event: &KeyDownEvent) -> bool {
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let control = self.keyboard_control_focus.get();
        match event.keystroke.key.as_str() {
            "enter" | "up" | "down" | "left" | "right" => control || self.splitter_focus,
            "space" => control && self.keyboard_navigated.get(),
            _ => false,
        }
    }
    /// Asks for a frame of the bar.
    fn changed(&self) {
        let Some(chrome) = self.chrome.clone() else {
            return;
        };
        if !self.stale.replace(true) {
            let stale = self.stale.clone();
            self.app
                .spawn(async move |cx| {
                    stale.set(false);
                    cx.update(|cx| chrome.update(cx, |_, cx| cx.notify()));
                })
                .detach();
        }
    }
    /// Changes what the bar's tools were told.
    fn tell(&self, change: impl FnOnce(&mut toolbar::Bar)) {
        change(&mut self.bar.borrow_mut());
        self.changed();
    }
    /// The number the window goes by among the tabs.
    fn number(&self) -> isize {
        tabs::number(self.window.handle())
    }
    /// Home or a page shows over the project.
    fn aside(&self) -> bool {
        self.home.get() || self.pages.borrow().1.is_some()
    }
    /// The project behind Home, for the way back to it.
    fn back(&self) -> Option<String> {
        self.shown_project_name().filter(|_| self.home.get())
    }
    fn facts(&self) -> tabs::Facts {
        let title = self.document.borrow().0.clone();
        tabs::Facts {
            project: (!title.is_empty() && title != "Home").then_some(title),
            edited: self.edited.get(),
            file: self.file.borrow().clone(),
            attention: self.attention.get(),
            pages: self.pages.borrow().0.clone(),
        }
    }
    /// Home, and no project behind it.
    fn only_home(&self) -> bool {
        self.document.borrow().0 == "Home"
    }
    /// The desktop's own name for the window: the project it shows.
    fn say_title(&self) {
        let (title, edited) = (self.document.borrow().0.clone(), self.edited.get());
        self.later(move |window, _| {
            window.set_window_title(&title);
            window.set_window_edited(edited);
        });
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

    pub fn apply_control_styles(&mut self, registry: &ControlStyleRegistry) {
        self.controls = registry.clone();
        self.changed();
    }
    pub fn set_open_panels(&mut self, open: BTreeSet<String>) {
        self.tell(|bar| bar.open_panels = open);
    }
    pub fn set_export_progress(&mut self, activity: Option<ExportActivity>) {
        self.tell(|bar| bar.export = activity);
    }
    pub fn set_sync(&mut self, status: Option<SyncStatus>) {
        self.tell(|bar| bar.sync = status);
    }
    pub fn set_branch(&self, name: Option<String>, opens: bool) {
        self.tell(|bar| bar.branch = name.map(|name| (name, opens)));
    }
    pub fn set_agent_launcher(&mut self, snapshot: crate::agent_launcher::Snapshot) {
        self.tell(|bar| bar.launcher.update(snapshot, now()));
    }
    pub fn set_agent_button_context(&self, has_project: bool, panel_visible: bool) {
        self.tell(|bar| bar.agent = (has_project, panel_visible));
    }
    pub fn set_toolbar_declaration(&mut self, declaration: Option<Vec<serde_json::Value>>) {
        self.tell(|bar| bar.declaration = declaration);
    }
    /// What of the toolbar shows after overrides, context and overflow: its
    /// own items, the declared ones and the strips of extensions and mounts.
    pub fn interface_toolbar_visibility(&self) -> BTreeMap<String, bool> {
        let hidden = TOOLBAR.iter().map(|id| ((*id).to_owned(), false));
        hidden.chain(self.interface_toolbar_bounds().into_keys().map(|id| (id, true))).collect()
    }
    /// Where the toolbar's items stand, in window points.
    pub fn interface_toolbar_bounds(&self) -> BTreeMap<String, serde_json::Value> {
        self.standing.items().into_iter().map(|(id, b)| {
            let [x, y, w, h] = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
            (id, serde_json::json!({"x": x, "y": y, "w": w, "h": h}))
        }).collect()
    }
    /// An agent's click on the bar at `x`, `y`, in window points. Called with
    /// nobody holding this host: what it presses does what a person's press
    /// does.
    pub fn click_toolbar(host: &Rc<RefCell<Self>>, x: f32, y: f32, window: &mut Window, cx: &mut App) -> Clicked {
        let at = point(px(x), px(y));
        let chrome = host.borrow().chrome.clone();
        let Some((name, opens)) = chrome.and_then(|chrome| chrome.read(cx).control_at(at)) else {
            return Clicked::Nothing;
        };
        if opens {
            return Clicked::Menu(name);
        }
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        let was = window.mouse_position();
        let refused = fired(|| {
            let down = MouseDownEvent { button, position: at, modifiers, click_count: 1, first_mouse: false };
            let up = MouseUpEvent { button, position: at, modifiers, click_count: 1 };
            let over = |position| PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers });
            window.dispatch_event(over(at), cx);
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
            // The pointer itself is where the person has it.
            window.dispatch_event(over(was), cx);
        });
        match refused {
            true => Clicked::Persons(name),
            false => Clicked::Control { kind: "button", name, segment: None },
        }
    }
    pub fn set_extension_toolbar(&mut self, items: &[ExtensionToolbarItem]) {
        self.tell(|bar| bar.items = items.to_vec());
    }
    pub fn set_extension_toolbar_mods(&mut self, mods: &[ExtensionToolbarMod]) {
        self.tell(|bar| bar.mods = mods.to_vec());
    }
    /// The bar fades with the interface as its look changes.
    pub fn set_toolbar_ink(&self, alpha: f64) {
        self.ink.set(alpha);
    }
    pub fn apply_toolbar_override(&mut self, over: &crate::control_plane::ToolbarOverride) {
        self.tell(|bar| bar.over = over.clone());
    }
    pub fn set_extension_add_items(&mut self, entries: &[ExtensionAddMenuItem]) {
        self.tell(|bar| bar.add = entries.to_vec());
    }
    pub fn focus_toolbar(&self, reverse: bool) -> bool {
        let Some(chrome) = self.chrome.clone() else {
            return false;
        };
        self.later(move |window, cx| chrome.update(cx, |chrome, cx| chrome.focus(reverse, window, cx)));
        true
    }
    /// Checks the timeline's edit tool in the Select segment's menu.
    pub fn select_timeline_tool(&self, tool: &str) {
        self.tell(|bar| bar.timeline_tool = tool.into());
    }
    pub fn select_tool(&self, command: &str) {
        self.tell(|bar| bar.tool = command.into());
    }
    pub fn set_shape_variant(&self, variant: &str) {
        self.tell(|bar| bar.shape = variant.into());
    }
    pub fn set_task(&mut self, status: Option<TaskStatus>) {
        self.tell(|bar| bar.task = status.filter(|status| !status.title.is_empty()));
    }
    /// Files dropped are files already here; nothing is waited for.
    pub fn set_receiving_drops(&mut self, pending: usize) {
        self.tell(|bar| bar.receiving = pending);
    }
    /// How much of the window's top the bar takes.
    pub fn toolbar_inset(&self) -> f32 {
        title_bar::height(&self.tokens)
    }

    // The agent's marks.

    pub fn agent_effect_frames(&self) -> u64 {
        0
    }
    pub(super) fn apply_agent_status(&mut self, status: AgentStatus) {
        if status == self.agent_status {
            return;
        }
        self.agent_presence_generation.set(self.agent_presence_generation.get() + 1);
        self.agent_status = status;
        self.changed();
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
    /// Marks this window's tab while its project asks something.
    pub fn set_attention(&self, on: bool) {
        if self.attention.replace(on) != on {
            self.tell_tabs();
        }
    }
    /// Every tab beside this one shows it as it is now.
    fn tell_tabs(&self) {
        for number in tabs::group_of(self.number()).tabs {
            tabs::route(number, "syncTabs");
        }
    }
    pub fn set_document_metadata(
        &self,
        title: &str,
        subtitle: &str,
        edited: bool,
        path: Option<&Path>,
    ) {
        let next = (title.to_owned(), subtitle.to_owned());
        let changed = self.document.replace(next.clone()) != next;
        let path = path.map(|path| path.display().to_string());
        let moved = self.file.replace(path.clone()) != path;
        if self.edited.replace(edited) != edited || changed || moved {
            // The system window is the front tab's.
            if tabs::group_of(self.number()).front == self.number() {
                self.say_title();
            }
            self.changed();
            self.tell_tabs();
        }
    }
    pub fn document_title(&self) -> (String, String) {
        self.document.borrow().clone()
    }
    pub fn sync_tabs(&self) {
        self.changed();
    }
    /// The pages open in the strip (id and title) and the one showing over
    /// the project.
    pub fn set_pages(&self, pages: Vec<(String, String)>, shown: Option<usize>) {
        let next = (pages, shown);
        if self.pages.replace(next.clone()) != next {
            // The session records which pages are open (a relaunch opens them).
            self.send_command("persistSession", vec![]);
            self.changed();
            self.tell_tabs();
        }
    }
    pub fn page_ids(&self) -> Vec<String> {
        self.pages.borrow().0.iter().map(|(id, _)| id.clone()).collect()
    }
    /// Home over the window: the document's own controls step aside.
    pub fn set_home(&self, home: bool) {
        if self.home.replace(home) != home {
            self.changed();
        }
    }
    pub fn update_tokens(&mut self, tokens: Tokens) {
        if let Some(update) = &self.native_style {
            update(&tokens, &self.look);
        }
        self.tokens = tokens;
        self.changed();
        self.later(|window, _| window.refresh());
    }
    /// Where the window stands when it doesn't fill the screen: left, top,
    /// width and height, in points.
    pub fn frame(&self) -> [f64; 4] {
        let Bounds { origin, size } = self.plain.get();
        [origin.x, origin.y, size.width, size.height].map(|side| f64::from(f32::from(side)))
    }
    pub fn persist_other_tabs(&self) {
        let own = self.number();
        for number in tabs::group_of(own).tabs.into_iter().filter(|number| *number != own) {
            tabs::route(number, "persistSession");
        }
    }
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.get()
    }
    pub fn is_maximized(&self) -> bool {
        self.maximized.get()
    }
    pub fn is_key(&self) -> bool {
        in_front(self.window.handle(), &self.active)
    }
    pub fn set_window_id(&self, id: u64) {
        self.id.set(id);
    }
    /// This window's place in its tab group's strip (0 when alone).
    pub fn tab_index(&self) -> usize {
        let own = self.number();
        tabs::group_of(own).tabs.iter().position(|number| *number == own).unwrap_or(0)
    }
    /// The session id of the first tab of this one's window, when it is
    /// another one's.
    pub fn tab_leader(&self) -> Option<u64> {
        let group = tabs::group_of(self.number());
        let first = *group.tabs.first().filter(|_| group.tabs.len() > 1)?;
        tabs::id_of(first).filter(|id| *id != 0)
    }
    /// The window's size when the app last ran. Where it stood is the
    /// desktop's to say.
    pub fn apply_frame(&self, frame: [f64; 4], fullscreen: bool, maximized: bool) {
        let [_, _, w, h] = crate::session::sane_frame(frame);
        self.later(move |window, _| {
            window.resize(size(px(w as f32), px(h as f32)));
            if maximized && !window.is_maximized() {
                window.zoom_window();
            }
            if fullscreen && !window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        });
    }
    /// The desktop places a new window.
    pub fn cascade_from(&self, _from: [f64; 4]) {}
    /// This window becomes a tab of the one with the session id `leader`.
    pub fn join_tabs(&self, leader: u64) {
        let own = self.number();
        self.later(move |window, cx| match tabs::with_id(leader) {
            Some(leader) => tabs::join_group(leader, own, None, cx),
            None => window.set_visible(true),
        });
    }
    /// How many windows share this one's tabs, and whether their strip shows.
    pub fn tab_info(&self) -> (usize, bool) {
        let count = tabs::group_of(self.number()).tabs.len();
        (count, count > 1 || crate::tabs_mode())
    }
    /// What the menus and the palette read of the editor.
    pub fn publish_menu_state(&self, state: &MenuState) {
        self.sync_tabs();
        if self.menu_state.borrow().as_ref() != Some(state) {
            *self.menu_state.borrow_mut() = Some(state.clone());
            self.changed();
        }
    }
    /// Queues a command for this window's editor, as a menu row would.
    pub fn send_command(&self, name: &str, args: Vec<serde_json::Value>) {
        let command = Command { name: name.into(), args, token: None };
        if !refuses(&command) {
            let _ = self.sender.try_send(command);
        }
    }
    /// Carries out a command of the window's or the system's own. False when
    /// the editor has to.
    pub fn system(&self, name: &str) -> bool {
        match name {
            "quit" => quit(&self.app),
            "closeWindow" | "closeTab" => request_close(&self.window),
            "syncTabs" => self.sync_tabs(),
            "nextTab" | "previousTab" => {
                let (own, by) = (self.number(), if name == "nextTab" { 1 } else { -1 });
                self.later(move |_, cx| tabs::select_beside(own, by, cx));
            }
            "moveTabToNewWindow" => {
                let own = self.number();
                self.later(move |_, cx| tabs::detach(own, cx));
            }
            "mergeAllWindows" => {
                let own = self.number();
                self.later(move |_, cx| tabs::merge_all(own, cx));
            }
            _ => return false,
        }
        true
    }

    // Sheets and menus of the window's own.

    pub fn prompt_workspace_name(&self, _workspace: &str) {}
    pub fn edit_workspace_definition(&self, _json: &str) {}
    pub fn close_flowchart(&mut self) {}
    pub fn flowchart_open(&self) -> bool {
        false
    }
    pub fn toggle_flowchart(&mut self, _rows: Vec<FlowchartRow>, _document: u64) -> bool {
        false
    }
    /// Opens the panel for `spec`, or has the one that is open show it.
    pub fn show_versions(&mut self, spec: super::version_rows::Spec) {
        let told = &self.changes_told;
        let same = {
            let asked = told.asked.borrow();
            if told.open.get() && *asked == spec {
                return;
            }
            told.open.get() && (asked.kind, asked.of_branch) == (spec.kind, spec.of_branch)
        };
        if !same {
            told.close(&self.sender);
        }
        told.ask(spec);
        told.open.set(true);
        let tokens = self.tokens.clone();
        self.change_panel(move |panel, window, cx| panel.show(!same, tokens, window, cx));
    }
    fn change_panel(&self, act: impl FnOnce(&mut changes::Panel, &mut Window, &mut Context<changes::Panel>) + 'static) {
        if let Some(panel) = self.changes.clone() {
            self.later(move |window, cx| panel.update(cx, |panel, cx| act(panel, window, cx)));
        }
    }
    /// Shows that one of the two is to be chosen: both are ringed for a moment.
    pub fn point_at_choice(&self) {
        self.change_panel(|panel, _, cx| panel.point_at_choice(cx));
    }
    /// Draws what is open again: somebody's photo came.
    pub fn draw_versions_again(&self) {
        self.change_panel(|_, _, cx| cx.notify());
    }
    /// It is open. What it offers is the person's to answer, as a menu is.
    pub fn versions_open(&self) -> bool {
        self.changes_told.open.get()
    }
    pub fn close_versions(&mut self) {
        if self.changes_told.close(&self.sender) {
            self.change_panel(|panel, window, cx| panel.go(window, cx));
        }
    }
    /// The Comment tool is in hand or not, and whether a comment is open.
    pub fn set_commenting(&self, on: bool, _writing: bool, list: Option<Rect>) {
        self.commenting.set(on);
        self.comment_ground.list.set(list);
        if !on {
            self.comment_ground.clear();
        }
    }
    pub(crate) fn comment_crosshair(&self, x: f32, y: f32) -> bool {
        self.comment_ground.crosshair(x, y, false)
    }
    pub fn commenting(&self) -> bool {
        self.commenting.get()
    }

    pub(super) fn present_native_panels(&self) -> bool {
        let [w, h] = self.size().map(f64::from);
        self.native_present.as_ref().is_some_and(|present| present(w, h))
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

impl Drop for Host {
    fn drop(&mut self) {
        tabs::closed(self.number());
    }
}

/// The sides of the window the desktop holds: all when it isn't ours to round.
fn window_tiling(window: &Window) -> Tiling {
    match window.window_decorations() {
        Decorations::Client { tiling } if !window.is_fullscreen() && !window.is_maximized() => tiling,
        _ => Tiling::tiled(),
    }
}
/// Square where nothing can be seen through them: without room for a shadow.
fn window_corners(t: &Tokens, tiling: Tiling, window: &Window) -> Corners<Pixels> {
    if window.outer_margin() == Edges::default() {
        return Corners::default();
    }
    // Concentric with the panels, a dock's gap inside it.
    let radius = px(t.metrics.panel_radius + t.metrics.dock_gap);
    let corner = |a: bool, b: bool| if a || b { Pixels::ZERO } else { radius };
    Corners {
        top_left: corner(tiling.top, tiling.left),
        top_right: corner(tiling.top, tiling.right),
        bottom_right: corner(tiling.bottom, tiling.right),
        bottom_left: corner(tiling.bottom, tiling.left),
    }
}
/// What lies over the whole of `window`, cut to its corners. A window with no
/// room for a shadow is not drawn rounded.
pub fn over_window<E: Styled>(mut over: E, t: &Tokens, window: &Window) -> E {
    if window.outer_margin() != Edges::default() {
        let corners = window_corners(t, window_tiling(window), window);
        over.style().corner_radii = CornersRefinement {
            top_left: Some(corners.top_left.into()),
            top_right: Some(corners.top_right.into()),
            bottom_right: Some(corners.bottom_right.into()),
            bottom_left: Some(corners.bottom_left.into()),
        };
    }
    over
}

/// The shadow of a window that floats, and the hairline that parts it from
/// what is behind it; both step back with the window.
fn window_shadow(t: &Tokens, active: bool) -> Vec<BoxShadow> {
    let shade = |alpha: f32, y: f32, blur: f32, spread: f32| BoxShadow {
        color: crate::kit::ink(0x000000, alpha).into(),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    let dark = t.scheme == pm_design::Scheme::Dark;
    let line = if dark { 0.5 } else { 0.14 };
    let (near, far) = if active { (0.16, 0.24) } else { (0.1, 0.1) };
    vec![shade(line, 0., 0., 1.), shade(near, 2., 6., 0.), shade(far, 8., 20., -2.)]
}
/// The edges and corners the window is resized by, half in it and half in the
/// shadow's room. None on a side the desktop holds.
fn edges(tiling: Tiling, window: &Window) -> Vec<AnyElement> {
    if !window.is_resizable() || tiling == Tiling::tiled() {
        return vec![];
    }
    let margin = window.outer_margin();
    let size = window.viewport_size();
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let out = |margin: Pixels| REACH[0].min(f32::from(margin));
    let [l, t, r, b] = [out(margin.left), out(margin.top), out(margin.right), out(margin.bottom)];
    let (inside, c) = (REACH[1], CORNER);
    use ResizeEdge::*;
    [
        (Top, c, -t, w - 2. * c, t + inside),
        (Bottom, c, h - inside, w - 2. * c, b + inside),
        (Left, -l, c, l + inside, h - 2. * c),
        (Right, w - inside, c, r + inside, h - 2. * c),
        // The corners over the sides, an L of two each.
        (TopLeft, -l, -t, l + c, t + inside),
        (TopLeft, -l, -t, l + inside, t + c),
        (TopRight, w - c, -t, r + c, t + inside),
        (TopRight, w - inside, -t, r + inside, t + c),
        (BottomLeft, -l, h - inside, l + c, b + inside),
        (BottomLeft, -l, h - c, l + inside, b + c),
        (BottomRight, w - c, h - inside, r + c, b + inside),
        (BottomRight, w - inside, h - c, r + inside, b + c),
    ]
    .into_iter()
    .filter(|(edge, ..)| {
        let held = |one: bool, other: bool| one || other;
        !match edge {
            Top => tiling.top,
            Bottom => tiling.bottom,
            Left => tiling.left,
            Right => tiling.right,
            TopLeft => held(tiling.top, tiling.left),
            TopRight => held(tiling.top, tiling.right),
            BottomLeft => held(tiling.bottom, tiling.left),
            BottomRight => held(tiling.bottom, tiling.right),
        }
    })
    .map(|(edge, x, y, w, h)| {
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w.max(0.)))
            .h(px(h.max(0.)))
            .occlude()
            .cursor(match edge {
                Top | Bottom => CursorStyle::ResizeUpDown,
                Left | Right => CursorStyle::ResizeLeftRight,
                TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
                TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            })
            .into_any_element()
    })
    .collect()
}

/// Tells the launch side when the left button goes down and comes up over the
/// window, whoever takes the press. Any press ends going about by Tab.
fn watch_button(host: &Rc<RefCell<Host>>) -> impl IntoElement + use<> {
    let host = host.clone();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                if phase.capture() {
                    host.borrow().keyboard_navigated.set(false);
                }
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
/// A key pressed in the popout, which has no shortcuts of its own: it does what
/// it does in the editor, but for the bar's and Ctrl+W, which closes the popout.
pub fn popout_key_down(
    host: &Rc<RefCell<Host>>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let key = &event.keystroke;
    let own = key.key == "f10" || key.key == "w" && key.modifiers == Modifiers::control();
    !own && menu_bar::key_down(host, event, window, cx)
}
pub fn popout_key_up(
    host: &Rc<RefCell<Host>>,
    event: &KeyUpEvent,
    window: &mut Window,
    cx: &mut App,
) {
    menu_bar::key_up(host, event, window, cx);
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
    if let Some(sender) = open(|one| in_front(one.window, &one.active).then(|| one.sender.clone())).first() {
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
/// Quit was chosen: the menu bar's, Ctrl+Q, or Ctrl+Q over a sheet.
pub fn quit(app: &AsyncApp) {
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
/// Brings `window` forward to be answered: a tab behind another shows.
pub fn bring_forward(window: &OsWindowRef) {
    show_in_tab_group(window);
}
pub fn show_in_tab_group(window: &OsWindowRef) {
    let number = tabs::number(window.handle());
    in_window(window, move |_, cx| tabs::select(number, cx));
}
/// Asks `window` to close, a tab without the others of its window.
pub fn request_close(window: &OsWindowRef) {
    tabs::route(tabs::number(window.handle()), "closeOnlyTab");
}
/// The windows that take turns as `window`'s tabs, itself among them.
pub fn window_tabs(window: &OsWindowRef) -> Vec<AnyWindowHandle> {
    tabs::group_of(tabs::number(window.handle())).tabs.into_iter().filter_map(tabs::window_of).collect()
}
/// Settings › General › Open Projects In: for the next project, and for the
/// windows already open.
pub fn apply_tabs_mode(tabs: bool) {
    crate::set_tabs_mode(tabs);
    if let Some((window, app)) = open(|one| Some((one.window, one.app.clone()))).first() {
        let number = tabs::number(*window);
        later(app, *window, move |_, cx| tabs::follow_setting(number, tabs, cx));
    }
}
pub fn editor_window_tabbing(_window: &OsWindowRef) {}
/// The session id of the editor window in front, if one is.
pub fn front_window_id() -> Option<u64> {
    open(|one| in_front(one.window, &one.active).then(|| one.id.get())).first().copied()
}
/// The session ids of the editor windows open now.
pub fn live_window_ids() -> Vec<u64> {
    open(|one| Some(one.id.get()).filter(|id| *id != 0))
}
/// Whether the person can see `window`'s content, as far as the desktop says.
pub fn window_shown(_window: &OsWindowRef) -> bool {
    true
}
pub fn restore_tab_index(window: &OsWindowRef, index: usize) {
    tabs::set_restored_index(tabs::number(window.handle()), index);
}
/// After a relaunch: `member` is a tab of `leader`'s window again, at the
/// place it had.
pub(crate) fn join_restored_tab(leader: u64, member: u64) {
    if let Some(member) = tabs::with_id(member)
        && let Some(window) = tabs::window_of(member)
    {
        in_window(&window.into(), move |window, cx| match tabs::with_id(leader) {
            Some(leader) => tabs::join_restored(leader, member, cx),
            None => window.set_visible(true),
        });
    }
}
/// After a relaunch: the window that was in front comes forward.
pub fn bring_session_window(id: u64) {
    if let Some(number) = tabs::with_id(id)
        && let Some(window) = tabs::window_of(number)
    {
        show_in_tab_group(&window.into());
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

#[cfg(test)]
mod tests {
    use super::Host;
    use gpui::{Context, IntoElement, ParentElement, Render, Window, div};
    use pm_design::{Scheme, Tokens};
    use std::{cell::RefCell, rc::Rc};

    struct Empty(Rc<RefCell<Host>>);
    impl Render for Empty {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let back = cx.focus_handle();
            Host::around(&self.0, div().into_any_element(), &back, window, cx)
        }
    }

    /// An agent's `pm.ui.tree()` asks inside the app's own update.
    #[gpui::test]
    fn says_where_the_toolbar_stands_while_the_app_is_in_use(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| Empty(Host::install(window, Tokens::editor(Scheme::Dark, Default::default()), cx).0));
        cx.run_until_parked();
        let host = view.read_with(cx, |view, _| view.0.clone());
        let (shown, bounds) = cx.update(|_, _| (host.borrow().interface_toolbar_visibility(), host.borrow().interface_toolbar_bounds()));
        assert!(shown["home"] && bounds["home"]["w"].as_f64().unwrap() > 0., "{bounds:?}");
    }
}
