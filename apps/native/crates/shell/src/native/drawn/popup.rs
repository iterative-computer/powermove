//! A window's menus share one overlay. All geometry is in the parent's points.
use super::{chooser::Chooser, palette::Search};
use crate::{MenuEntry, kit, layout::Rect, menu, symbol};
use gpui::{prelude::*, *};
use pm_design::{Elevation, Tokens};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

const PAD: f32 = 6.;
const ROW: f32 = 28.;
const SEARCH: f32 = 42.;

pub enum PopupAt {
    Pointer,
    Below(Bounds<Pixels>),
    Above(Bounds<Pixels>),
}

/// Panel options are addressed by preorder index, counting headers and rules.
pub fn popup(
    window: &mut Window,
    options: &[Value],
    place: PopupAt,
    cx: &mut App,
    choose: impl FnOnce(Option<usize>, &mut App) + 'static,
) {
    fn entries(options: &[Value], next: &mut usize) -> Vec<MenuEntry> {
        options
            .iter()
            .map(|v| {
                let index = *next;
                *next += 1;
                if v.is_null() || v["separator"] == true {
                    return MenuEntry::separator();
                }
                let label = v["label"].as_str().or(v.as_str()).unwrap_or_default();
                if v["header"] == true {
                    return MenuEntry::header(label);
                }
                let mut item =
                    MenuEntry::item(label, index.to_string()).checked(v["checked"] == true);
                item.enabled = v["disabled"] != true && v["enabled"] != false;
                item.shortcut = v
                    .get("command")
                    .or_else(|| v.get("id"))
                    .and_then(Value::as_str)
                    .and_then(menu::chord_for);
                if let Some(children) = v["children"].as_array() {
                    item.children = entries(children, next);
                }
                item
            })
            .collect()
    }
    let (anchor, above) = match place {
        PopupAt::Pointer => (
            Bounds::new(window.mouse_position(), Default::default()),
            false,
        ),
        PopupAt::Below(bounds) => (bounds, false),
        PopupAt::Above(bounds) => (bounds, true),
    };
    let mut popup = Popup::new(entries(options, &mut 0), rect(anchor), move |key, _, cx| {
        choose(key.and_then(|s| s.parse().ok()), cx);
    });
    popup.above = above;
    popup.levels[0].details = options
        .iter()
        .map(|v| v["detail"].as_str().unwrap_or_default().to_owned())
        .collect();
    popup.preselect(None);
    show(window, cx, popup);
}

pub fn show_popup(
    entries: Vec<MenuEntry>,
    anchor: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    show_popup_with_icons(entries, anchor, window, cx, vec![], done)
}

pub fn show_popup_with_icons(
    entries: Vec<MenuEntry>,
    anchor: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    icons: Vec<String>,
    done: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    let mut popup = Popup::new(entries, rect(anchor), done);
    popup.icons = icons;
    popup.preselect(None);
    show(window, cx, popup);
}

/// Choices of the pop-up control `owner`. A detail line and the current value
/// are addressed by row index, including separators.
pub(crate) fn show_choices(
    owner: EntityId,
    entries: Vec<MenuEntry>,
    anchor: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    details: Vec<String>,
    selected: Option<usize>,
    done: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    let mut popup = Popup::new(entries, rect(anchor), done);
    popup.owner = Some(owner);
    popup.levels[0].details = details;
    popup.preselect(selected);
    show(window, cx, popup);
}

/// The rows of `owner`'s list changed: if it is open, it shows them now.
/// `moved` says where each of its rows is in the new ones.
pub(crate) fn refresh_choices(
    owner: EntityId,
    entries: Vec<MenuEntry>,
    details: Vec<String>,
    moved: Vec<Option<usize>>,
    cx: &mut App,
) {
    // After whatever draws or updates the list now.
    cx.defer(move |cx| {
        let layers: Vec<_> =
            WINDOWS.with_borrow(|map| map.values().filter_map(|r| r.view.upgrade()).collect());
        let open = |layer: &Entity<Layer>| {
            layer.read(cx).popup.as_ref().is_some_and(|p| p.owner == Some(owner))
        };
        let Some(layer) = layers.into_iter().find(open) else {
            return;
        };
        layer.update(cx, |layer, cx| {
            if let Some(popup) = layer.popup.as_mut() {
                popup.refresh(entries, details, &moved);
                cx.notify();
            }
        });
    });
}

pub(super) fn rect(b: Bounds<Pixels>) -> Rect {
    Rect {
        x: b.origin.x.into(),
        y: b.origin.y.into(),
        w: b.size.width.into(),
        h: b.size.height.into(),
    }
}

type Done = Box<dyn FnOnce(Option<String>, &mut Window, &mut App)>;
pub(super) struct Popup {
    /// The pop-up control whose list this is.
    owner: Option<EntityId>,
    levels: Vec<Level>,
    anchor: Rect,
    pub above: bool,
    icons: Vec<String>,
    pub search: Option<Search>,
    /// The model picker, drawn in place of the levels.
    pub chooser: Option<Chooser>,
    done: Option<Done>,
    prefix: String,
    typed: Instant,
    last: Option<(Point<Pixels>, Instant)>,
}

struct Level {
    items: Vec<MenuEntry>,
    details: Vec<String>,
    selected: Option<usize>,
    offset: f32,
    bounds: Rect,
}

fn height(item: &MenuEntry, detail: &str) -> f32 {
    if item.label.is_empty() {
        9.
    } else if detail.is_empty() {
        ROW
    } else {
        44.
    }
}

fn selectable(item: &MenuEntry) -> bool {
    item.enabled && !item.header && !item.label.is_empty()
}

impl Level {
    fn new(items: Vec<MenuEntry>) -> Self {
        Self {
            items,
            details: vec![],
            selected: None,
            offset: 0.,
            bounds: Rect::default(),
        }
    }

    fn detail(&self, index: usize) -> &str {
        self.details.get(index).map_or("", String::as_str)
    }

    fn top(&self, index: usize) -> f32 {
        (0..index)
            .map(|i| height(&self.items[i], self.detail(i)))
            .sum()
    }

    fn content(&self) -> f32 {
        self.top(self.items.len())
    }

    fn reveal(&mut self) {
        if let Some(i) = self.selected {
            let y = self.top(i);
            let bottom = y + height(&self.items[i], self.detail(i));
            self.offset = self.offset.max(bottom - self.bounds.h).min(y);
        }
    }

    fn select(&mut self, start: usize, backwards: bool, prefix: &str) {
        let n = self.items.len();
        for step in 0..n {
            let i = (start % n + if backwards { n - step } else { step }) % n;
            let item = &self.items[i];
            if selectable(item) && item.label.to_lowercase().starts_with(prefix) {
                self.selected = Some(i);
                self.reveal();
                return;
            }
        }
    }

    fn hit(&self, pos: Point<Pixels>) -> Option<usize> {
        let mut y = f32::from(pos.y) - self.bounds.y + self.offset;
        if y < self.offset {
            return None;
        }
        if y >= self.offset + self.bounds.h {
            return None;
        }
        self.items.iter().enumerate().position(|(i, item)| {
            y -= height(item, self.detail(i));
            y < 0.
        })
    }
}

impl Popup {
    pub(super) fn new(
        items: Vec<MenuEntry>,
        anchor: Rect,
        done: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            owner: None,
            levels: vec![Level::new(items)],
            anchor,
            above: false,
            icons: vec![],
            search: None,
            chooser: None,
            done: Some(Box::new(done)),
            prefix: String::new(),
            typed: Instant::now(),
            last: None,
        }
    }

    pub(super) fn preselect(&mut self, selected: Option<usize>) {
        let level = &mut self.levels[0];
        level.selected = selected
            .filter(|&i| level.items.get(i).is_some_and(selectable))
            .or_else(|| level.items.iter().position(|i| i.checked && selectable(i)));
    }

    /// Other rows for an open list: the highlighted one stays highlighted, and
    /// where it is on the screen, as far as the list can scroll.
    fn refresh(&mut self, items: Vec<MenuEntry>, details: Vec<String>, moved: &[Option<usize>]) {
        self.levels.truncate(1);
        let level = &mut self.levels[0];
        let to = |i: usize| moved.get(i).copied().flatten().filter(|&i| i < items.len());
        let highlighted = level.selected.and_then(to);
        // Without one, the first row in sight stays.
        let first = (0..level.items.len()).find(|&i| level.top(i + 1) > level.offset);
        let held = level.selected.filter(|_| highlighted.is_some()).or(first);
        let held = held.and_then(|i| Some((to(i)?, level.top(i) - level.offset)));
        (level.items, level.details) = (items, details);
        if let Some((i, above)) = held {
            level.offset = (level.top(i) - above).max(0.);
        }
        self.preselect(highlighted);
        self.last = None;
    }

    pub(super) fn refresh_search(&mut self) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let mut level = Level::new(search.items());
        level.selected = level.items.iter().position(selectable);
        self.levels = vec![level];
    }

    fn layout(&mut self, width: f32, height: f32) {
        let margin = 2. * PAD;
        let mut parent = None;
        for (depth, level) in self.levels.iter_mut().enumerate() {
            let search = self.search.as_ref().filter(|_| depth == 0);
            let header = if search.is_some() { SEARCH } else { 0. };
            let content = level.content();
            let width_hint = level
                .items
                .iter()
                .enumerate()
                .map(|(index, i)| {
                    let label = (i.label.chars().count() as f32 * 7.5)
                        .max(level.detail(index).chars().count() as f32 * 6.5);
                    let key = i
                        .shortcut
                        .as_deref()
                        .map_or(0., |s| menu::glyphs(s).len() as f32 * 7. + 16.);
                    label + key + 64.
                })
                .fold(192., f32::max)
                .min(440.);
            let w = search
                .map_or(width_hint, |s| s.width())
                .max(if depth == 0 { self.anchor.w } else { 0. })
                .min((width - 2. * margin).max(0.));
            let h = content
                .min(search.map_or(f32::MAX, |s| s.height()))
                .min((height - 2. * margin - header).max(0.));
            let (x, y) = if let Some((p, top)) = parent {
                let p: Rect = p;
                let right = p.x + p.w + margin;
                let left = p.x - margin - w;
                (
                    if right + w <= width - margin || left < margin && p.x < width - p.x - p.w {
                        right
                    } else {
                        left
                    },
                    top,
                )
            } else if search.is_some_and(|s| s.palette) {
                ((width - w) / 2., height * 0.15 + header)
            } else {
                let below = self.anchor.y + self.anchor.h + PAD + header;
                let above = self.anchor.y - PAD - h;
                let up = if self.above {
                    above >= margin + header || below + h > height - margin
                } else {
                    below + h > height - margin
                        && self.anchor.y > height - self.anchor.y - self.anchor.h
                };
                (self.anchor.x + PAD, if up { above } else { below })
            };
            let bounds = Rect {
                x: x.max(margin).min((width - margin - w).max(margin)),
                y: y.max(margin + header)
                    .min((height - margin - h).max(margin + header)),
                w,
                h,
            };
            if level.bounds != bounds {
                level.bounds = bounds;
                level.reveal();
            }
            level.offset = level.offset.clamp(0., (content - h).max(0.));
            parent = Some((
                bounds,
                bounds.y + level.top(level.selected.unwrap_or(0)) - level.offset,
            ));
        }
    }

    fn activate(&mut self, depth: usize, index: usize, keyboard: bool) -> Option<String> {
        let level = &mut self.levels[depth];
        let item = &level.items[index];
        if !selectable(item) {
            return None;
        }
        level.selected = Some(index);
        if item.children.is_empty() {
            return Some(item.command.clone());
        }
        let mut child = Level::new(item.children.clone());
        if keyboard {
            child.select(0, false, "");
        }
        self.levels.truncate(depth + 1);
        self.levels.push(child);
        self.prefix.clear();
        None
    }

    fn key(&mut self, key: &str, text: Option<&str>, shift: bool) -> Action {
        let depth = self.levels.len() - 1;
        let level = &mut self.levels[depth];
        let n = level.items.len();
        self.last = None;
        let backwards = key == "up" || key == "tab" && shift;
        match key {
            "left" | "escape" if depth > 0 => {
                self.levels.pop();
            }
            "escape" | "f10" => return Action::Close,
            "up" | "down" | "tab" => {
                let start = if backwards {
                    level
                        .selected
                        .unwrap_or(n)
                        .checked_sub(1)
                        .unwrap_or(n.saturating_sub(1))
                } else {
                    level.selected.map_or(0, |i| i + 1)
                };
                level.select(start, backwards, "");
            }
            "home" => level.select(0, false, ""),
            "end" => level.select(n.saturating_sub(1), true, ""),
            "pageup" | "pagedown" => {
                let step = ((level.bounds.h / ROW) as usize).max(1);
                let at = level.selected.unwrap_or(0);
                let up = key == "pageup";
                level.select(
                    if up {
                        at.saturating_sub(step)
                    } else {
                        (at + step).min(n.saturating_sub(1))
                    },
                    up,
                    "",
                );
            }
            "right" | "enter" | "space" if key != "space" || self.search.is_none() => {
                if let Some(i) = level.selected
                    && (key != "right" || !level.items[i].children.is_empty())
                    && let Some(command) = self.activate(depth, i, true)
                {
                    return Action::Choose(command);
                }
            }
            _ if self.search.is_some() => {
                if self.search.as_mut().unwrap().edit(key, text) {
                    self.refresh_search();
                }
            }
            _ => {
                if let Some(text) = text {
                    if self.typed.elapsed() > Duration::from_millis(850) {
                        self.prefix.clear();
                    }
                    self.typed = Instant::now();
                    let next = level.selected.map_or(0, |i| i + 1);
                    let text = text.to_lowercase();
                    let cycle = self.prefix == text;
                    if !cycle {
                        self.prefix.push_str(&text);
                    }
                    level.select(
                        if cycle || self.prefix == text {
                            next
                        } else {
                            level.selected.unwrap_or(0)
                        },
                        false,
                        &self.prefix,
                    );
                    return Action::Stay;
                }
            }
        }
        self.prefix.clear();
        Action::Stay
    }

    fn depth(&self, point: Point<Pixels>) -> Option<usize> {
        let (x, y) = (f32::from(point.x), f32::from(point.y));
        self.levels
            .iter()
            .enumerate()
            .rfind(|(i, level)| {
                let b = level.bounds;
                let head = if *i == 0 && self.search.is_some() {
                    SEARCH
                } else {
                    0.
                };
                (b.x - PAD..b.x + b.w + PAD).contains(&x)
                    && (b.y - PAD - head..b.y + b.h + PAD).contains(&y)
            })
            .map(|(i, _)| i)
    }

    fn scroll(&mut self, depth: usize, delta: f32) {
        self.levels.truncate(depth + 1);
        let level = &mut self.levels[depth];
        level.offset = (level.offset - delta).clamp(0., (level.content() - level.bounds.h).max(0.));
        level.selected = None;
        self.last = None;
    }

    fn press(&mut self, pos: Point<Pixels>) -> Action {
        let Some(depth) = self.depth(pos) else {
            return Action::Close;
        };
        if let Some(i) = self.levels[depth].hit(pos)
            && let Some(command) = self.activate(depth, i, false)
        {
            return Action::Choose(command);
        }
        Action::Stay
    }

    // Preserve the flyout while moving diagonally towards either of its
    // near corners. Recheck at rest so a neighbouring row is never trapped.
    fn hover(&mut self, pos: Point<Pixels>, force: bool) -> bool {
        let Some(depth) = self.depth(pos) else {
            return false;
        };
        let Some(i) = self.levels[depth].hit(pos) else {
            return false;
        };
        if !force
            && let Some((from, when)) = self.last
            && when.elapsed() < Duration::from_millis(300)
            && let Some(child) = self.levels.get(depth + 1)
            && self.levels[depth].selected != Some(i)
            && heading_towards(from, pos, child.bounds)
        {
            return true;
        }
        self.last = Some((pos, Instant::now()));
        let level = &mut self.levels[depth];
        if level.selected == Some(i) {
            return false;
        }
        let item = &level.items[i];
        level.selected = selectable(item).then_some(i);
        let open = item.enabled && !item.children.is_empty();
        self.levels.truncate(depth + 1);
        if open {
            self.activate(depth, i, false);
        }
        false
    }
}

fn heading_towards(from: Point<Pixels>, pos: Point<Pixels>, child: Rect) -> bool {
    let x = f32::from(from.x);
    let edge = if x < child.x {
        child.x
    } else {
        child.x + child.w
    };
    let dx = f32::from(pos.x) - x;
    if dx == 0. || dx.signum() != (edge - x).signum() {
        return false;
    }
    let projected = f32::from(from.y) + f32::from(pos.y - from.y) * (edge - x) / dx;
    ((child.y - 16.)..=child.y + child.h + 16.).contains(&projected)
}

#[derive(Debug, PartialEq)]
pub(super) enum Action {
    Stay,
    Close,
    Choose(String),
}

// Host commands can arrive outside GPUI dispatch. Hand them to the owning
// window on the next turn, after the borrow of the editor has ended.
type Request = Box<dyn FnOnce(&mut Layer, &mut Window, &mut Context<Layer>)>;
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Menu,
    Palette,
    Picker,
    Chooser,
}

struct Route {
    view: WeakEntity<Layer>,
    send: async_channel::Sender<Request>,
    open: Rc<Cell<Option<Kind>>>,
}
thread_local! {
    static WINDOWS: RefCell<HashMap<WindowId, Route>> = RefCell::new(HashMap::new());
}

/// A menu is open in this window.
pub fn is_open(window: &Window) -> bool {
    WINDOWS.with_borrow(|map| {
        map.get(&window.window_handle().window_id())
            .is_some_and(|route| route.open.get().is_some())
    })
}

pub(super) fn picker_open(id: WindowId) -> bool {
    WINDOWS.with_borrow(|map| {
        map.get(&id)
            .is_some_and(|route| route.open.get() == Some(Kind::Picker))
    })
}

/// The window the model picker is open in.
pub(super) fn chooser_window() -> Option<WindowId> {
    WINDOWS.with_borrow(|map| {
        map.iter().find(|(_, route)| route.open.get() == Some(Kind::Chooser)).map(|(id, _)| *id)
    })
}

pub(super) fn post(
    id: WindowId,
    f: impl FnOnce(&mut Layer, &mut Window, &mut Context<Layer>) + 'static,
) -> bool {
    WINDOWS.with_borrow(|map| {
        map.get(&id)
            .is_some_and(|route| route.send.try_send(Box::new(f)).is_ok())
    })
}

fn view(window: &Window) -> Option<Entity<Layer>> {
    WINDOWS.with_borrow(|map| map.get(&window.window_handle().window_id())?.view.upgrade())
}

pub(super) fn show(window: &mut Window, cx: &mut App, mut popup: Popup) {
    if let Some(view) = view(window) {
        view.update(cx, |layer, cx| layer.show(popup, window, cx));
    } else if let Some(done) = popup.done.take() {
        window.defer(cx, move |window, cx| done(None, window, cx));
    }
}

pub(super) fn key_down(event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    if !is_open(window) {
        return false;
    }
    if let Some(view) = view(window) {
        view.update(cx, |layer, cx| layer.key(event, window, cx));
    }
    true
}

pub fn menu_overlay(window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
    if window.has_active_prompt() {
        return div().absolute().into_any_element();
    }
    let layer = window.use_keyed_state("menu-overlay", cx, |window, cx| {
        let id = window.window_handle().window_id();
        let (send, recv) = async_channel::unbounded::<Request>();
        let open = Rc::new(Cell::new(None));
        WINDOWS.with_borrow_mut(|map| {
            map.insert(
                id,
                Route {
                    view: cx.weak_entity(),
                    send,
                    open: open.clone(),
                },
            )
        });
        cx.on_release(move |_, _| {
            WINDOWS.with_borrow_mut(|map| {
                if map
                    .get(&id)
                    .is_some_and(|route| route.view.upgrade().is_none())
                {
                    map.remove(&id);
                }
            });
        })
        .detach();
        cx.observe_window_activation(window, |layer: &mut Layer, window, cx| {
            if !window.is_window_active() {
                layer.finish(None, window, cx);
            }
        })
        .detach();
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(request) = recv.recv().await {
                if cx
                    .update(|window, cx| view.update(cx, |layer, cx| request(layer, window, cx)))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Layer {
            popup: None,
            focus: cx.focus_handle(),
            before: None,
            open,
            hover_task: None,
            pointer: window.mouse_position(),
        }
    });
    deferred(layer).priority(1000usize).into_any_element()
}

pub(super) struct Layer {
    pub popup: Option<Popup>,
    focus: FocusHandle,
    before: Option<FocusHandle>,
    open: Rc<Cell<Option<Kind>>>,
    hover_task: Option<Task<()>>,
    pub pointer: Point<Pixels>,
}

impl Layer {
    pub fn show(&mut self, popup: Popup, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(None, window, cx);
        self.before = window.focused(cx);
        self.focus.focus(window, cx);
        self.pointer = window.mouse_position();
        let empty = popup.levels[0].items.is_empty() && popup.chooser.is_none();
        self.open.set(Some(match &popup.search {
            None if popup.chooser.is_some() => Kind::Chooser,
            None => Kind::Menu,
            Some(s) if s.palette => Kind::Palette,
            Some(_) => Kind::Picker,
        }));
        self.popup = Some(popup);
        if empty {
            self.finish(None, window, cx);
        }
        cx.notify();
    }

    pub fn finish(&mut self, command: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        self.hover_task = None;
        self.open.set(None);
        if self.focus.is_focused(window) {
            if let Some(before) = self.before.take() {
                before.focus(window, cx);
            } else {
                window.blur(cx);
            }
        }
        if let Some(done) = popup.done.take() {
            window.defer(cx, move |window, cx| done(command, window, cx));
        }
        cx.notify();
    }

    pub fn chooser(&mut self) -> Option<&mut Chooser> {
        self.popup.as_mut()?.chooser.as_mut()
    }

    pub fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Stay => cx.notify(),
            Action::Choose(command) => {
                if self.chooser().is_some_and(|c| c.stays(&command, window)) {
                    return;
                }
                if let Some(search) = self.popup.as_mut().and_then(|p| p.search.as_mut())
                    && search.choose(&command, window, cx)
                {
                    return;
                }
                self.finish(Some(command), window, cx);
            }
            Action::Close => self.finish(None, window, cx),
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.popup else {
            return;
        };
        self.hover_task = None;
        let stroke = &event.keystroke;
        let m = stroke.modifiers;
        let key = stroke.key.as_str();
        let text = if m.secondary() || m.platform || m.alt {
            None
        } else {
            stroke
                .key_char
                .as_deref()
                .or_else(|| (key.chars().count() == 1).then_some(key))
        };
        let action =
            if let Some(chooser) = &mut popup.chooser {
                chooser.key(key, text, m.secondary())
            } else if m.secondary() && key == "k" && popup.search.as_ref().is_some_and(|s| s.palette) {
                Action::Close
            } else {
                popup.key(key, text, m.shift)
            };
        self.act(action, window, cx);
        cx.stop_propagation();
    }

    fn moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.popup else {
            return;
        };
        cx.stop_propagation();
        let pos = event.position;
        // GPUI refreshes hover at the stationary pointer after a redraw.
        // That must not undo a keyboard selection or restart the aim timer.
        if self.pointer == pos {
            return;
        }
        self.pointer = pos;
        self.hover_task = None;
        if popup.hover(pos, false) {
            self.hover_task = Some(cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(280))
                    .await;
                let _ = view.update(cx, |layer, cx| {
                    if let Some(popup) = &mut layer.popup {
                        popup.hover(pos, true);
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(popup) = &mut self.popup else {
            return;
        };
        let Some(depth) = popup.depth(event.position) else {
            return;
        };
        self.hover_task = None;
        popup.scroll(depth, event.delta.pixel_delta(px(ROW)).y.into());
        cx.notify();
    }
}

impl Render for Layer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(popup) = &mut self.popup else {
            return div().absolute().into_any_element();
        };
        let size = window.viewport_size();
        popup.layout(size.width.into(), size.height.into());
        let t = super::tokens_in(window);
        let mut root = div()
            .id("menu-veil")
            .absolute()
            .left_0()
            .top_0()
            .size_full()
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(Self::moved))
            .on_scroll_wheel(cx.listener(Self::scroll));
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            root = root.on_mouse_down(
                button,
                cx.listener(move |layer, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    if let Some(popup) = &mut layer.popup {
                        let action = if button == MouseButton::Left {
                            popup.press(event.position)
                        } else {
                            Action::Close
                        };
                        layer.act(action, window, cx);
                    }
                }),
            );
        }
        if let Some(chooser) = &popup.chooser {
            return root.children(chooser.draw(popup.anchor, &t, window, cx)).into_any_element();
        }
        for (depth, level) in popup.levels.iter().enumerate() {
            let b = level.bounds;
            let search = popup.search.as_ref().filter(|_| depth == 0);
            let header = if search.is_some() { SEARCH } else { 0. };
            let radius = if search.is_some() {
                t.radius.xl
            } else {
                t.radius.lg
            };
            let mut card = div()
                .absolute()
                .left(px(b.x - PAD))
                .top(px(b.y - PAD - header))
                .w(px(b.w + 2. * PAD))
                .h(px(b.h + 2. * PAD + header))
                .p(px(PAD))
                .bg(rgb(t.colors.floating))
                .rounded(px(radius))
                .shadow(kit::shadows(&t, Elevation::Menu));
            if let Some(search) = search {
                card = card.child(search.header(&t, window));
            }
            let mut rows = div().relative().w_full().h(px(b.h)).overflow_hidden();
            let mut y = -level.offset;
            for (i, item) in level.items.iter().enumerate() {
                if y >= b.h {
                    break;
                }
                let detail = level.detail(i);
                if y + height(item, detail) > 0. {
                    let icon = (depth == 0).then(|| popup.icons.get(i)).flatten();
                    let row = row(
                        item,
                        detail,
                        level.selected == Some(i),
                        icon,
                        radius,
                        &t,
                        window,
                    );
                    rows = rows.child(row.absolute().top(px(y)));
                }
                y += height(item, detail);
            }
            let total = level.content();
            if total > b.h {
                let h = (b.h * b.h / total).max(16.).min(b.h);
                let top = (b.h - h) * level.offset / (total - b.h);
                rows = rows.child(
                    div()
                        .absolute()
                        .right_0()
                        .top(px(top))
                        .w(px(3.))
                        .h(px(h))
                        .rounded_full()
                        .bg(kit::ink(t.colors.text, 0.26)),
                );
            }
            root = root.child(card.child(rows));
        }
        root.into_any_element()
    }
}

fn row(
    item: &MenuEntry,
    detail: &str,
    selected: bool,
    icon: Option<&String>,
    radius: f32,
    t: &Tokens,
    window: &Window,
) -> Div {
    let c = &t.colors;
    let mut row = div()
        .w_full()
        .h(px(height(item, detail)))
        .flex()
        .items_center()
        .px(px(8.))
        .gap(px(7.));
    if item.label.is_empty() {
        return row.child(div().w_full().h(px(1.)).bg(rgb(c.hairline)));
    }
    let ink = if item.header {
        c.muted
    } else if !item.enabled {
        c.faint
    } else {
        c.text
    };
    let glyph = |name: &str| symbol::symbol(name, 12., symbol::Weight::Medium, ink, window);
    if selected {
        row = row
            .rounded(px(t.radius.nested(radius, PAD)))
            .bg(rgb(c.fill_strong));
    }
    let mut mark = div().w(px(14.)).flex_none().flex().justify_center();
    if item.checked {
        mark = mark.child(glyph("checkmark"));
    }
    if !item.header {
        row = row.child(mark);
    }
    if let Some(icon) = icon.filter(|s| !s.is_empty()) {
        row = row.child(glyph(icon));
    }
    let label = div()
        .w_full()
        .whitespace_nowrap()
        .text_fade(px(14.))
        .text_color(rgb(ink))
        .text_size(px(if item.header {
            t.typography.minimum
        } else {
            t.typography.body
        }))
        .child(item.label.clone());
    let mut lines = div().flex_1().min_w_0().child(label);
    if !detail.is_empty() {
        lines = lines.child(
            div()
                .w_full()
                .whitespace_nowrap()
                .text_fade(px(14.))
                .text_color(rgb(if item.enabled { c.muted } else { c.faint }))
                .text_size(px(t.typography.minimum))
                .child(detail.to_owned()),
        );
    }
    row = row.child(lines);
    if let Some(key) = &item.shortcut {
        row = row.child(
            div()
                .flex_none()
                .text_size(px(t.typography.minimum))
                .text_color(rgb(if item.enabled { c.secondary } else { c.faint }))
                .child(menu::glyphs(key)),
        );
    }
    if !item.children.is_empty() {
        row = row.child(glyph("chevron.right"));
    }
    row
}

#[cfg(test)]
mod tests {
    use super::super::menu_bar;
    use super::{Action, MenuEntry, Popup, ROW, Rect, menu, point, px, selectable};
    use crate::native::MenuState;

    // Derive the expected leaves from the Mac model independently of the
    // drawn tree. Count duplicates too: Delete in Edit and Delete in Layer.
    fn expected(items: Vec<menu::Item>) -> Vec<String> {
        let mut commands = vec![];
        for item in items {
            let command = item.command.as_str();
            match command {
                "" => {}
                "openRecent" => commands.push("openRecentProject:one".into()),
                "panels" => commands.push("panel:toggle:timeline".into()),
                "workspaces" => commands.extend(
                    [
                        "workspace:edit",
                        "workspace:mine",
                        "layout:save",
                        "layout:edit",
                        "layout:delete:mine",
                        "layout:reset",
                    ]
                    .map(String::from),
                ),
                "new3d" if item.args.is_empty() => commands.extend(expected(menu::new3d())),
                "newLayers" => commands.extend(expected(menu::new_layers())),
                "newFile" => commands.extend(expected(menu::new_file())),
                "view3d" => commands.extend(expected(menu::view3d())),
                "tools" => commands.extend(expected(menu::tools())),
                "timelineTools" => commands.extend(expected(menu::timeline_tools())),
                "orderFrontStandardAboutPanel:" => commands.push("about".into()),
                "toggleTabOverview:" => commands.push("showAllTabs".into()),
                menu::QUIT_ACTION => commands.push("quit".into()),
                "toggleFullScreen:" => commands.push("fullscreen".into()),
                "performMiniaturize:" => commands.push("minimize".into()),
                "performZoom:" => commands.push("zoomWindow".into()),
                _ if item.role.is_some() => {}
                _ => commands.push(menu::palette_command(command, &item.args)),
            }
        }
        commands
    }

    fn reach(root: &[MenuEntry], path: &[usize], keyboard: bool) -> String {
        let mut popup = Popup::new(
            root.to_vec(),
            Rect {
                x: 6.,
                y: 34.,
                ..Default::default()
            },
            |_, _, _| {},
        );
        for (depth, &index) in path.iter().enumerate() {
            popup.layout(1100., 340.);
            let action = if keyboard {
                popup.key("home", None, false);
                for _ in 0..popup.levels[depth].items.len() {
                    if popup.levels[depth].selected == Some(index) {
                        break;
                    }
                    popup.key("down", None, false);
                }
                let level = &popup.levels[depth];
                assert_eq!(level.selected, Some(index), "{path:?}");
                let y = level.top(index) - level.offset;
                assert!(y >= 0. && y + ROW <= level.bounds.h);
                popup.key(
                    if depth + 1 == path.len() {
                        "enter"
                    } else {
                        "right"
                    },
                    None,
                    false,
                )
            } else {
                let level = &popup.levels[depth];
                let top = level.top(index);
                if top + ROW > level.bounds.h {
                    popup.scroll(depth, -top);
                }
                let level = &popup.levels[depth];
                let pos = point(
                    px(level.bounds.x + 20.),
                    px(level.bounds.y + top - level.offset + ROW / 2.),
                );
                assert_eq!(popup.depth(pos), Some(depth));
                popup.press(pos)
            };
            if let Action::Choose(command) = action {
                assert_eq!(depth + 1, path.len());
                return command;
            }
            assert_eq!(action, Action::Stay);
        }
        panic!("unreachable {path:?}");
    }

    #[test]
    fn every_m1_menu_item_can_be_clicked_and_chosen_by_keyboard() {
        fn visit(
            root: &[MenuEntry],
            items: &[MenuEntry],
            path: &mut Vec<usize>,
            commands: &mut Vec<String>,
        ) {
            for (index, item) in items.iter().enumerate() {
                if !selectable(item) {
                    continue;
                }
                path.push(index);
                if item.children.is_empty() {
                    for keyboard in [false, true] {
                        assert_eq!(
                            reach(root, path, keyboard),
                            item.command,
                            "{path:?} keyboard {keyboard}"
                        );
                    }
                    commands.push(item.command.clone());
                } else {
                    visit(root, &item.children, path, commands);
                }
                path.pop();
            }
        }
        let state = MenuState {
            panels: vec![("timeline".into(), "Timeline".into())],
            recent: vec![("one".into(), "One".into())],
            workspaces: vec![
                ("edit".into(), "Edit".into(), true),
                ("mine".into(), "Mine".into(), false),
            ],
            ..Default::default()
        };
        let root = menu_bar::entries(&state);
        let menus = menu::menus();
        assert_eq!(root.len(), menus.len());
        for (i, (title, items)) in menus.into_iter().enumerate() {
            assert_eq!(root[i].label, title);
            let mut actual = vec![];
            visit(&root, &root[i].children, &mut vec![i], &mut actual);
            let mut expected = expected(items);
            if title == "View" {
                expected.extend(
                    [
                        "viewer.media.automatic",
                        "viewer.media.originals",
                        "viewer.media.preferred",
                        "viewer.media.proxy",
                        "viewer.showRGB",
                        "viewer.showRed",
                        "viewer.showGreen",
                        "viewer.showBlue",
                        "viewer.showAlpha",
                        "viewer.showAlphaOverlay",
                        "viewer.showRangeOverlay",
                        "viewer.rulers",
                        "viewer.grid",
                        "viewer.clearGuides",
                        "viewer.lockGuides",
                        "viewer.snapping",
                        "viewer.safeAreas",
                        "viewer.guides",
                        "viewer.comments",
                        "viewer.popout",
                        "viewer.toggleProxies",
                        "toggleSkimming",
                        "toggleAudioSkimming",
                        "viewer.renderSelection",
                        "viewer.keepRendered",
                        "viewer.deleteRendered",
                        "viewer.applyLut",
                        "viewer.interpretFootage",
                        "viewer.interpret",
                        "viewer.interpret.0",
                        "viewer.interpret.1",
                        "viewer.interpret.2",
                        "viewer.interpret.3",
                        "viewer.interpret.4",
                        "viewer.interpret.5",
                        "viewer.interpret.6",
                    ]
                    .map(String::from),
                );
            }
            assert_eq!(actual, expected, "{title}");
        }
    }

    #[test]
    fn flyout_flips_at_the_edge_and_keeps_a_diagonal_path() {
        let mut p = Popup::new(
            vec![
                MenuEntry::submenu("File", vec![MenuEntry::item("Save", "save")]),
                MenuEntry::item("Other", "other"),
            ],
            Rect {
                x: 630.,
                y: 350.,
                ..Default::default()
            },
            |_, _, _| {},
        );
        p.layout(640., 360.);
        let b = p.levels[0].bounds;
        assert!(b.y + b.h <= 350. && b.x + b.w <= 640.);
        p.hover(point(px(b.x + 160.), px(b.y + 15.)), false);
        p.layout(640., 360.);
        let child = p.levels[1].bounds;
        assert!(child.x + child.w < b.x);
        p.key("left", None, false);
        p.key("up", None, false);
        assert_eq!(p.levels[0].selected, Some(1));
        p.hover(point(px(b.x + 160.), px(b.y + 15.)), false);
        p.layout(640., 360.);
        let crossing = point(px(b.x + 20.), px(b.y + 30.));
        assert!(p.hover(crossing, false));
        assert_eq!(p.levels.len(), 2);
        p.hover(crossing, true);
        assert_eq!(p.levels.len(), 1);
    }

    #[test]
    fn current_choice_and_detail_scroll_together() {
        let items = (0..40)
            .map(|i| MenuEntry::item(format!("Item {i}"), i.to_string()).checked(i == 30))
            .collect();
        let mut p = Popup::new(items, Rect::default(), |_, _, _| {});
        p.levels[0].details = vec!["Detail".into(); 40];
        p.preselect(None);
        p.layout(400., 240.);
        let level = &p.levels[0];
        let b = level.bounds;
        assert_eq!(level.selected, Some(30));
        assert_eq!(level.hit(point(px(b.x + 2.), px(b.y + b.h - 1.))), Some(30));
        p.key("down", None, false);
        assert_eq!(p.key("enter", None, false), Action::Choose("31".into()));
    }

    #[test]
    fn new_rows_leave_the_highlighted_one_where_it_is() {
        let items = |n: usize| (0..n).map(|i| MenuEntry::item(format!("Item {i}"), i.to_string())).collect();
        let mut p = Popup::new(items(40), Rect::default(), |_, _, _| {});
        p.levels[0].details = vec!["Checking…".into(); 40];
        p.preselect(Some(20));
        p.layout(400., 240.);
        let place = |p: &Popup| p.levels[0].top(p.levels[0].selected.unwrap()) - p.levels[0].offset;
        let before = place(&p);
        // Lower rows, and two more before all the others.
        p.refresh(items(42), vec![], &(0..40).map(|i| Some(i + 2)).collect::<Vec<_>>());
        p.layout(400., 240.);
        assert_eq!((p.levels[0].selected, place(&p)), (Some(22), before));
        // It is gone: nothing else is highlighted in its place.
        p.refresh(items(3), vec![], &[None; 42]);
        p.layout(400., 240.);
        assert_eq!((p.levels[0].selected, p.levels[0].offset), (None, 0.));
    }

    #[test]
    fn typing_and_arrows_skip_disabled_items_and_headers() {
        let mut disabled = MenuEntry::item("Save", "save");
        disabled.enabled = false;
        let mut p = Popup::new(
            vec![
                MenuEntry::header("Start"),
                disabled,
                MenuEntry::separator(),
                MenuEntry::item("Split", "split"),
                MenuEntry::item("Save As", "saveAs"),
            ],
            Rect::default(),
            |_, _, _| {},
        );
        p.layout(600., 200.);
        p.key("home", None, false);
        p.key("up", None, false);
        assert_eq!(p.key("enter", None, false), Action::Choose("saveAs".into()));
        p.key("s", Some("s"), false);
        p.key("a", Some("a"), false);
        assert_eq!(p.key("enter", None, false), Action::Choose("saveAs".into()));
        p.key("down", None, false);
        assert_eq!(p.key("enter", None, false), Action::Choose("split".into()));
        assert_eq!(p.key("escape", None, false), Action::Close);
    }
}
