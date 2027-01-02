//! The one bar of the window: its buttons where the desktop has them, the
//! menu, Home, the open projects, the tools, and what is left of it to move
//! the window by.
use super::super::{shared::*, tab_layout::TabLayout, toolbar_style::*};
use super::{
    Host,
    mounts::{self, Mounts},
    tabs::{self, Inks, Press, wide},
    toolbar::{self, Act, Around, Button, Item, Lead, Zones, spelled},
};
use crate::{
    kit::{Kit, apply_material, ink, key},
    motion::Motion,
    symbol::{Weight, symbol},
};
use gpui::{prelude::*, *};
use pm_design::{
    ControlShape, ResolvedControlStyle, Scheme, Tokens, UiComponentSpec, is_protected_command, tab,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    f32::consts::TAU,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

/// Between two single glyphs, between two tools of one set, and between what
/// belongs apart.
pub(super) const GAP: f32 = 6.;
const GROUP_GAP: f32 = 5.;
const SPACE_GAP: f32 = 8.;
/// From the window's side to the first bare glyph.
pub(super) const SIDE: f32 = 12.;
/// A capsule stands this far round the buttons in it.
const INSET: f32 = 4.;
/// How wide a tool is in its set.
const TOOL: f32 = 34.;
/// What of its ground a capsule takes away or adds, a chosen tool on it, and
/// Export in a window that is not in front.
const CAPSULE: [f32; 2] = [0.042, 0.088];
const CHOSEN: f32 = 0.09;
const LOUD_BEHIND: [f32; 2] = [0.15, 0.19];
/// Clear of the tools in the middle, on both sides.
const CLEAR: f32 = 16.;
/// From a button's end to its words, and from its ring or its glyph to them;
/// a glyph has air of its own.
const WORDS_PAD: f32 = 12.;
const WORDS_GAP: f32 = 6.;
const GLYPH_GAP: f32 = 2.;
/// What a button's variants add to its width, and their chevron, this far
/// from the button's end.
const VARIANTS: f32 = 12.;
const CHEVRON: f32 = 12.;
const CHEVRON_END: f32 = 5.;
/// What the chevron of a button that is its menu adds.
const OPENS: f32 = 9.;
/// A filled glyph's square reads as large as a symbol of the toolbar's size
/// when it is this much larger, as on the Mac. One matched on its own (Home)
/// keeps its size.
const GLYPH: f32 = 1.4;
/// The least of the project's name that always shows.
const TITLE_MIN: f32 = 132.;
const RING: f32 = 13.;
/// A flat button, as the Mac has it: no lower than this, its words this far
/// from its ends and its glyph; its glyph alone with its chevron; two tools.
const FLAT: f32 = 26.;
const FLAT_PAD: f32 = 10.;
const FLAT_GAP: f32 = 5.;
const FLAT_OPENS: f32 = 10.;
const FLAT_TOOLS: f32 = 2.;

/// How large a toolbar item draws its glyph.
fn points(glyph: &str, t: &Tokens) -> f32 {
    let own = crate::icons::glyph(glyph).is_some_and(|g| g.size != 1.);
    t.metrics.symbol_toolbar * if own { 1. } else { GLYPH }
}
/// How high the bar is.
pub(super) fn height(t: &Tokens) -> f32 {
    t.metrics.toolbar
}
fn capsule_height(t: &Tokens) -> f32 {
    t.metrics.control + 2. * INSET
}
fn of_scheme(t: &Tokens, [light, dark]: [f32; 2]) -> Rgba {
    ink(tab::ink(t.scheme), if t.scheme == Scheme::Dark { dark } else { light })
}
/// A capsule's fill; on a light ground a hairline holds it together.
fn capsule(d: Div, t: &Tokens) -> Div {
    d.rounded(px(capsule_height(t) / 2.)).bg(of_scheme(t, CAPSULE)).when(t.scheme == Scheme::Light, |d| {
        d.shadow(vec![BoxShadow {
            color: ink(0x000000, 0.1).into(),
            offset: Default::default(),
            blur_radius: px(0.),
            spread_radius: px(0.5),
            inset: true,
        }])
    })
}

/// The ground of a styled capsule `high`: glass, or its stock one.
fn ground(d: Div, t: &Tokens, style: &ResolvedControlStyle, high: f32) -> Div {
    let d = if style.material.is_glass() { apply_material(d, style) } else { capsule(d, t) };
    edged(d.rounded(px(round(style, high))), style)
}
/// A capsule's corner, unless its style has one.
fn round(style: &ResolvedControlStyle, high: f32) -> f32 {
    match style.shape {
        ControlShape::Capsule | ControlShape::Pill => high / 2.,
        _ if style.explicit_radius => style.radius.min(high / 2.),
        _ => high / 2.,
    }
}
fn flat_height(style: &ResolvedControlStyle, t: &Tokens) -> f32 {
    style.height.unwrap_or(t.metrics.control).round().clamp(FLAT, height(t))
}

/// How a button sits in the bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Seat {
    /// It is a capsule of its own.
    Alone,
    /// One of a row of single glyphs in one capsule.
    Row,
    /// One of a set of tools in theirs.
    Set,
    /// It has no capsule, only what its style gives it.
    Flat,
}
impl Seat {
    fn height(self, t: &Tokens, style: &ResolvedControlStyle) -> f32 {
        match self {
            Self::Alone => capsule_height(t),
            Self::Flat => flat_height(style, t),
            _ => t.metrics.control,
        }
    }
}
/// Whether `item` is a single glyph, which shares a capsule with its like.
fn plain(item: &Item) -> bool {
    matches!(item, Item::Group { buttons, style, .. }
        if !style.wants_flat_native_replacement()
            && matches!(&buttons[..], [b] if b.words.is_empty() && b.menu.is_empty() && !b.loud && b.lead == Lead::Glyph))
}
/// Whether the item at `at` shares a capsule with the one before it.
fn joins(items: &[Item], at: usize) -> bool {
    let both = at.checked_sub(1).and_then(|before| Some((items.get(before)?, items.get(at)?)));
    both.is_some_and(|(a, b)| plain(a) && plain(b) && a.style() == b.style())
}
fn seat(items: &[Item], at: usize) -> Seat {
    if items[at].style().is_some_and(ResolvedControlStyle::wants_flat_native_replacement) {
        return Seat::Flat;
    }
    let several = matches!(&items[at], Item::Group { buttons, .. } if buttons.len() > 1);
    match (several, joins(items, at) || joins(items, at + 1)) {
        (true, _) => Seat::Set,
        (_, true) => Seat::Row,
        _ => Seat::Alone,
    }
}
/// Where a part's items stand from its left, and the capsules round them.
#[derive(Debug, Default, PartialEq)]
struct Spread {
    at: Vec<f32>,
    /// Where each starts, its width, and the item whose style it has.
    capsules: Vec<(f32, f32, usize)>,
    width: f32,
}
fn spread(items: &[Item], widths: &[f32]) -> Spread {
    let mut out = Spread::default();
    let (mut x, mut from, mut first) = (0., 0., true);
    for (i, item) in items.iter().enumerate() {
        if *item == Item::Space {
            out.at.push(x);
            continue;
        }
        let seat = seat(items, i);
        let (joined, shares) = (joins(items, i), matches!(seat, Seat::Row | Seat::Set));
        // What belongs to one item stands as near as what shares a capsule.
        let near = joined || i > 0 && items[i - 1].id() == item.id();
        if !std::mem::take(&mut first) {
            x += if near { GAP } else { SPACE_GAP };
        }
        if shares && !joined {
            from = x;
            x += INSET;
        }
        out.at.push(x);
        x += widths[i];
        if shares && !joins(items, i + 1) {
            x += INSET;
            out.capsules.push((from, x - from, i));
        }
    }
    out.width = x;
    out
}

/// A control the arrow keys reach, in the order they are drawn.
struct Stop {
    id: SharedString,
    /// What it is called, where its id doesn't say.
    name: SharedString,
    focus: FocusHandle,
    /// The menu Down opens under it.
    menu: Vec<MenuEntry>,
    is: Use,
}
/// What a control does besides being pressed.
#[derive(Default)]
pub(super) enum Use {
    #[default]
    Pressed,
    /// It opens its menu.
    Opens,
    /// It is written in: the arrows are its own.
    Writes,
    /// Up and Down move it.
    Slides(Box<UiComponentSpec>),
    /// What is chosen in its menu stays shown.
    Chooses(Box<UiComponentSpec>),
}
/// Where each control was drawn.
pub(super) type Places = Rc<RefCell<HashMap<SharedString, Bounds<Pixels>>>>;
/// Remembers where what it stands in is drawn.
pub(super) fn mark(places: Places, id: SharedString) -> impl IntoElement {
    canvas(move |bounds, _, _| { places.borrow_mut().insert(id, bounds); }, |_, _, _, _| {}).absolute().inset_0()
}
/// The ring of the control the keyboard is on.
pub(super) fn ring_of(radius: f32, t: &Tokens) -> Div {
    div().absolute().inset_0().rounded(px(radius)).shadow(vec![BoxShadow {
        color: ink(t.colors.text, 0.42).into(),
        offset: Default::default(),
        blur_radius: px(0.),
        spread_radius: px(1.5),
        inset: true,
    }])
}

/// Where the toolbar's controls stand. The host has it too: it is asked while
/// the app is in use, when nobody may read the bar itself.
#[derive(Clone, Default)]
pub(super) struct Standing {
    places: Places,
    /// The toolbar's items and the controls each is made of.
    shown: Rc<RefCell<Vec<(String, Vec<String>)>>>,
}

impl Standing {
    /// The items by their own names.
    pub fn items(&self) -> Vec<(String, Bounds<Pixels>)> {
        let places = self.places.borrow();
        self.shown
            .borrow()
            .iter()
            .filter_map(|(id, controls)| {
                let mut all = controls.iter().filter_map(|control| places.get(control.as_str()));
                let first = *all.next()?;
                Some((id.clone(), all.fold(first, |whole, one| whole.union(one))))
            })
            .collect()
    }
}

pub(super) struct Chrome {
    pub host: Weak<RefCell<Host>>,
    pub motion: Motion<u64>,
    stops: Vec<Stop>,
    handles: HashMap<SharedString, FocusHandle>,
    /// The control Tab comes back to.
    last: Option<SharedString>,
    /// The control whose menu is open.
    open: Option<SharedString>,
    standing: Standing,
    /// The places of the frame before, for who asks while this one is laid out.
    were: HashMap<SharedString, Bounds<Pixels>>,
    pub mounts: Mounts,
    /// How wide each mount stands in this frame.
    wide: HashMap<String, f32>,
    /// The tabs' own style, if they have one.
    pub tab_style: Option<ResolvedControlStyle>,
    /// The left button is down on the bar itself: moving, it takes the window.
    held: bool,
    /// Turns the rings whose share is unknown.
    turning: Option<Task<()>>,
    turns: bool,
    since: Instant,
    // The strip of tabs (`tabs`).
    pub strip: Option<TabLayout>,
    pub strip_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub press: Option<Press>,
    pub settling: Option<isize>,
    pub edge_task: Option<Task<()>>,
    _buttons: Subscription,
}

impl Chrome {
    pub fn new(host: Weak<RefCell<Host>>, standing: Standing, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        Self {
            host,
            motion: Motion::default(),
            stops: vec![],
            handles: HashMap::new(),
            last: None,
            open: None,
            standing,
            were: HashMap::new(),
            mounts: Mounts::default(),
            wide: HashMap::new(),
            tab_style: None,
            held: false,
            turning: None,
            turns: false,
            since: Instant::now(),
            strip: None,
            strip_bounds: Rc::default(),
            press: None,
            settling: None,
            edge_task: None,
            _buttons: window.observe_button_layout_changed(move |_, cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            }),
        }
    }

    pub fn send(&self, name: &str, args: Vec<serde_json::Value>) {
        crate::telemetry::command(name, pm_telemetry::Via::Toolbar);
        if let Some(host) = self.host.upgrade() {
            host.borrow().send_command(name, args);
        }
    }
    /// Runs a row of one of the bar's menus.
    pub fn chosen(&self, row: &str) {
        let (name, args) = command_and_args(row);
        // An edit tool of the timeline is the Select tool with it in hand.
        if name.starts_with("timeline.tool:") {
            self.send("toolSelect", vec![]);
        }
        if !name.is_empty() {
            self.send(&name, args);
        }
    }

    // The keyboard.

    /// `id` is a control of the bar: Tab reaches one of them, the arrows the
    /// others.
    pub fn stop(&mut self, id: &SharedString, cx: &mut Context<Self>) -> FocusHandle {
        let focus = self.handles.entry(id.clone()).or_insert_with(|| cx.focus_handle()).clone();
        self.stop_at(id, focus, Use::Pressed)
    }
    /// The same with the focus of its own it has.
    pub fn stop_at(&mut self, id: &SharedString, focus: FocusHandle, is: Use) -> FocusHandle {
        let first = self.stops.is_empty();
        let focus = focus.tab_index(0).tab_stop(self.last.as_ref().map_or(first, |last| last == id));
        self.stops.push(Stop { id: id.clone(), name: id.clone(), focus: focus.clone(), menu: vec![], is });
        focus
    }
    /// What the control just made a stop is called, opens and does.
    pub fn says(&mut self, name: &str, menu: Vec<MenuEntry>, is: Use) {
        if let Some(stop) = self.stops.last_mut() {
            (stop.name, stop.menu, stop.is) = (name.to_owned().into(), menu, is);
        }
    }
    /// The control at `at`, by its name, and whether a press there opens a
    /// menu.
    pub fn control_at(&self, at: Point<Pixels>) -> Option<(String, bool)> {
        let (stop, place) = self.stops.iter().find_map(|stop| {
            let place = self.place(&stop.id)?;
            place.contains(&at).then_some((stop, place))
        })?;
        let menus = ["menu", "project", "tabs.all", "more"];
        let own = stop.id.strip_prefix("shell.toolbar.").is_some_and(|id| menus.contains(&id));
        let variants = !stop.menu.is_empty() && at.x > place.right() - px(CHEVRON + 2. * CHEVRON_END);
        let opens = own || variants || matches!(stop.is, Use::Opens | Use::Chooses(_));
        Some((stop.name.to_string(), opens))
    }
    pub fn places(&self) -> Places {
        self.standing.places.clone()
    }
    pub fn focused(&self, window: &Window) -> Option<usize> {
        self.stops.iter().position(|stop| stop.focus.is_focused(window))
    }
    fn focus_at(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stop) = self.stops.get(at) else {
            return;
        };
        self.last = Some(stop.id.clone());
        window.focus(&stop.focus.clone(), cx);
        cx.notify();
    }
    /// Takes the keyboard: at the control it last had, else at that end.
    pub fn focus(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.last.as_ref().and_then(|id| self.stops.iter().position(|s| s.id == *id));
        let end = if reverse { self.stops.len().saturating_sub(1) } else { 0 };
        self.focus_at(last.unwrap_or(end), window, cx);
    }
    /// A key while one of the bar's controls has the keyboard. False leaves it
    /// to the control (Return, Space) and to the window's shortcuts.
    pub fn key(
        &mut self,
        event: &KeyDownEvent,
        back: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.key == "escape" && self.put_back(cx) {
            return true;
        }
        let Some(at) = self.focused(window) else {
            return false;
        };
        let m = event.keystroke.modifiers;
        if m.control || m.platform {
            return false;
        }
        let count = self.stops.len();
        match &self.stops[at].is {
            Use::Writes if event.keystroke.key != "escape" => return false,
            Use::Slides(spec) => {
                let by = match event.keystroke.key.as_str() {
                    "up" => 1.,
                    "down" => -1.,
                    _ => 0.,
                };
                if by != 0. {
                    let spec = spec.clone();
                    self.slide(&spec, by, cx);
                    return true;
                }
            }
            _ => {}
        }
        match event.keystroke.key.as_str() {
            "left" => self.focus_at((at + count - 1) % count, window, cx),
            "right" => self.focus_at((at + 1) % count, window, cx),
            "home" => self.focus_at(0, window, cx),
            "end" => self.focus_at(count - 1, window, cx),
            "escape" => window.focus(back, cx),
            "down" | "menu" => self.open_at(at, window, cx),
            "f10" if m.shift => self.open_at(at, window, cx),
            _ => return false,
        }
        true
    }
    fn open_at(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (id, menu) = (self.stops[at].id.clone(), self.stops[at].menu.clone());
        if let Some(number) = id.strip_prefix("shell.toolbar.tab.").and_then(|n| n.parse().ok()) {
            let anchor = self.place(&id).unwrap_or_default();
            self.tab_menu(number, anchor, window, cx);
        } else if id == "shell.toolbar.project" {
            self.project_menu(window, cx);
        } else if id == "shell.toolbar.tabs.all" {
            self.all_tabs(window, cx);
        } else if id == "shell.toolbar.menu" {
            self.app_menu(window, cx);
        } else if !menu.is_empty() {
            if let Use::Chooses(spec) = &self.stops[at].is {
                let spec = spec.clone();
                return self.choose_from(&id, menu, &spec, window, cx);
            }
            self.menu(&id, menu, window, cx, |command, this, _| this.chosen(&command));
        }
    }
    #[cfg(test)]
    pub fn menu_of(&self, id: &str) -> Option<Vec<MenuEntry>> {
        self.stops.iter().find(|stop| stop.id.as_ref() == id).map(|stop| stop.menu.clone())
    }
    #[cfg(test)]
    pub fn focused_id(&self, window: &Window) -> Option<String> {
        self.focused(window).map(|at| self.stops[at].id.to_string())
    }
    /// Opens the menu of the control `id`.
    pub fn open_stop(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.stops.iter().position(|stop| stop.id.as_ref() == id) {
            self.open_at(at, window, cx);
        }
    }

    // What the controls share.

    /// Where a control was last drawn.
    pub fn place(&self, id: &str) -> Option<Bounds<Pixels>> {
        let places = self.standing.places.borrow();
        if places.is_empty() { &self.were } else { &*places }.get(id).copied()
    }
    /// Remembers where `d` is drawn, for the menu under it and for whoever
    /// asks what stands where.
    pub fn placed(&self, d: Stateful<Div>, id: &SharedString) -> Stateful<Div> {
        d.child(mark(self.places(), id.clone()))
    }
    /// The ring of the control the keyboard is on.
    pub fn ring(&self, focus: &FocusHandle, radius: f32, t: &Tokens, window: &Window) -> Option<Div> {
        (focus.is_focused(window) && window.last_input_was_keyboard()).then(|| ring_of(radius, t))
    }
    /// A menu under the control `id`, which stays lit while it is open.
    pub fn menu(
        &mut self,
        id: &str,
        rows: Vec<MenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
        chosen: impl FnOnce(String, &mut Self, &mut Context<Self>) + 'static,
    ) {
        let anchor = self.place(id).unwrap_or_default();
        self.open = Some(id.to_owned().into());
        cx.notify();
        let weak = cx.weak_entity();
        super::popup::show_popup(rows, anchor, window, cx, move |command, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.open = None;
                cx.notify();
                if let Some(command) = command {
                    chosen(command, this, cx);
                }
            });
        });
    }
    /// One glyph on the bar itself, round under the pointer.
    #[allow(clippy::too_many_arguments)]
    pub fn glyph_button(
        &mut self,
        id: &'static str,
        glyph: &str,
        points: f32,
        tip: &str,
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = SharedString::from(id);
        let focus = self.stop(&id, cx);
        let (hover, radius) = (key(&id), t.metrics.control / 2.);
        let color = if kit.hovered(hover) > 0.5 { inks.text } else { inks.secondary };
        let d = div()
            .id(id.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(t.metrics.control))
            .rounded(px(radius))
            .role(gpui::Role::Button)
            .aria_label(tip.to_owned())
            .track_focus(&focus)
            .tooltip(kit.tooltip(spelled(tip)))
            .when(self.open.as_ref() == Some(&id), |d| d.bg(ink(tab::ink(t.scheme), inks.fill)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let d = kit
            .wash(d, hover, radius)
            .child(symbol(glyph, points, Weight::Medium, color, window))
            .children(self.ring(&focus, radius, t, window));
        self.placed(d, &id)
    }

    // The tools.

    fn width(&self, item: &Item, seat: Seat, t: &Tokens, window: &Window) -> f32 {
        match item {
            Item::Title | Item::Space => 0.,
            Item::Mount { target, .. } => self.wide.get(target).copied().unwrap_or(0.),
            Item::Words { words, style, .. } => {
                let (size, weight) = font_of(style, t, t.typography.regular_weight);
                wide(words, size, weight, window).ceil() + 2. * words_pad(style, t)
            }
            Item::Group { buttons, style, .. } => {
                let several = buttons.len() > 1;
                buttons.iter().map(|b| button_width(b, seat, several, style, t, window)).sum::<f32>()
                    + group_gap(seat, style) * buttons.len().saturating_sub(1) as f32
            }
        }
    }
    fn spread(&self, items: &[Item], t: &Tokens, window: &Window) -> Spread {
        let widths: Vec<f32> =
            items.iter().enumerate().map(|(i, item)| self.width(item, seat(items, i), t, window)).collect();
        spread(items, &widths)
    }
    /// One part of the bar from `x` on.
    #[allow(clippy::too_many_arguments)]
    fn part(
        &mut self,
        items: &[Item],
        x: f32,
        row: &mut Vec<(f32, AnyElement)>,
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let spread = self.spread(items, t, window);
        let high = capsule_height(t);
        for (from, width, of) in spread.capsules {
            let Some(style) = items[of].style() else { continue };
            let under = ground(div(), t, style, high).w(px(width)).h(px(high)).opacity(style.opacity);
            row.push((x + from, under.into_any_element()));
        }
        for (i, item) in items.iter().enumerate() {
            let element = match item {
                Item::Title | Item::Space => continue,
                Item::Words { id, words, style } => {
                    let (size, weight) = font_of(style, t, t.typography.regular_weight);
                    let flat = seat(items, i) == Seat::Flat;
                    let words = div()
                        .relative()
                        .flex()
                        .items_center()
                        .px(px(words_pad(style, t)))
                        .whitespace_nowrap()
                        .font_family(pm_design::TEXT_FONT)
                        .font_weight(FontWeight(weight))
                        .text_size(px(size))
                        .text_color(rgb(style.text_color.unwrap_or(inks.secondary)))
                        .opacity(style.opacity)
                        .child(SharedString::from(words.clone()))
                        .child(mark(self.places(), words_id(id)));
                    match () {
                        _ if flat => flat_ground(words.h(px(flat_height(style, t))), t, style, style.flat_fill(None)),
                        _ if style.material.is_glass() => ground(words.h(px(high)), t, style, high),
                        _ => words,
                    }
                    .into_any_element()
                }
                Item::Mount { target, spec, .. } => div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .max_h(px(height(t)))
                    .child(mark(self.places(), mount_id(target)))
                    .child(self.mounted(spec, false, kit, window, cx))
                    .into_any_element(),
                Item::Group { buttons, style, .. } => {
                    let seat = seat(items, i);
                    let several = buttons.len() > 1;
                    let mut group = div().flex().flex_none().items_center().gap(px(group_gap(seat, style)));
                    for button in buttons {
                        group = group.child(self.button(button, seat, several, style, kit, inks, t, window, cx));
                    }
                    group.into_any_element()
                }
            };
            row.push((x + spread.at[i], element.into_any_element()));
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        b: &Button,
        seat: Seat,
        several: bool,
        style: &ResolvedControlStyle,
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = SharedString::from(b.id.clone());
        let focus = self.stop(&id, cx);
        let is = if b.act == Act::Open { Use::Opens } else { Use::Pressed };
        self.says(&b.name, if b.enabled { b.menu.clone() } else { vec![] }, is);
        let hover = key(&id);
        let (high, points) = (seat.height(t, style), points(&b.glyph, t));
        let flat = seat == Seat::Flat;
        let radius = match seat {
            Seat::Flat => style.radius.min(high / 2.),
            Seat::Alone => round(style, high),
            _ => (round(style, capsule_height(t)) - INSET).clamp(0., high / 2.),
        };
        let front = window.is_window_active();
        let enabled = b.enabled && !style.disabled;
        let lit = b.lit || self.open.as_ref() == Some(&id);
        // Over what it opened its tip would only be in the way.
        let asks = self.host.upgrade().is_some_and(|host| host.borrow().versions_open());
        let over = if enabled { kit.hovered(hover) } else { 0. };
        // Glass with a tint of its own takes the accent's place.
        let tinted = style.material.is_glass() && style.glass_tint.or(style.fill).is_some();
        let loud = b.loud && !flat && !tinted;
        let look = |pressed| {
            let state = FlatState { enabled, selected: lit, pressed, hovered: over > 0.5, accent: b.loud };
            flat_look(style, t, state)
        };
        let color = match loud && front {
            _ if flat => look(false).text,
            true => style.text_color.unwrap_or(0xffffff),
            false if lit || over > 0.5 => style.selected_text().unwrap_or(inks.text),
            false => style.text_color.unwrap_or(inks.secondary),
        };
        let fill = match loud {
            true if front => Some(rgb(t.colors.accent)),
            true => Some(of_scheme(t, LOUD_BEHIND)),
            false => None,
        };
        let opacity = match enabled {
            _ if flat => look(false).opacity as f32,
            true => style.opacity,
            false => style.opacity * 0.4,
        };
        let variants = !b.menu.is_empty() && b.act != Act::Open;
        let lead = match b.lead {
            Lead::Ring(share) => {
                self.turns |= share.is_none();
                Some(ring(share, self.since.elapsed().as_secs_f32(), color).into_any_element())
            }
            Lead::Glyph => (!b.glyph.is_empty())
                .then(|| symbol(&b.glyph, points, Weight::Medium, color, window)),
        };
        let act = b.act.clone();
        let menu = b.menu.clone();
        let opens = id.clone();
        let mut d = div()
            .id(id.clone())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(words_gap(b, seat)))
            .h(px(high))
            .w(px(button_width(b, seat, several, style, t, window)))
            .rounded(px(radius))
            .role(gpui::Role::Button)
            .aria_label(b.name.clone())
            .when(b.lit, |d| d.aria_toggled(Toggled::True))
            .track_focus(&focus)
            .when(!asks, |d| d.tooltip(kit.tooltip(spelled(&b.tip))))
            .children((seat == Seat::Alone && fill.is_none()).then(|| ground(div(), t, style, high).absolute().inset_0()))
            .children(fill.map(|fill| div().absolute().inset_0().rounded(px(radius)).bg(fill)))
            .when(lit && !flat, |d| {
                let chosen = style.selected_fill.or(style.active_fill);
                let chosen = chosen.map_or_else(|| ink(tab::ink(t.scheme), CHOSEN), rgb);
                d.child(div().absolute().inset_0().rounded(px(radius)).bg(chosen))
            })
            .when(opacity < 1., |d| d.opacity(opacity))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if flat {
            d = flat_ground(d, t, style, look(false).fill);
        }
        d = if b.words.is_empty() {
            let end = match seat {
                Seat::Flat => button_width(b, seat, several, style, t, window) - flat_opens(b, several),
                _ if opens_under(b) => glyph_width(seat, t, style) - CHEVRON_END,
                _ => glyph_width(seat, t, style),
            };
            d.pl(px((end - points) / 2.))
        } else {
            d.px(px(if flat { style.padding_x.unwrap_or(FLAT_PAD) } else { WORDS_PAD }))
        };
        if enabled {
            d = if flat {
                let pressed = look(true).fill;
                kit.track_hover(d, hover).when_some(pressed, |d, fill| d.active_style(move |s| s.bg(rgb(fill))))
            } else {
                kit.wash(d, hover, radius)
            };
            d = d.on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                match &act {
                    Act::Send(name, args) => {
                        let twice = matches!(e, ClickEvent::Mouse(_)) && e.click_count() == 2;
                        let mut args = args.clone();
                        // The project's push shows what would go or come
                        // first; with Alt it goes at once.
                        if name == "sync" && !e.modifiers().alt {
                            args = vec!["look".into()];
                        }
                        this.send(toolbar_click_command(name, twice), args);
                    }
                    Act::Open => {
                        this.menu(&opens, menu.clone(), window, cx, |command, this, _| this.chosen(&command));
                    }
                    Act::Nothing => {}
                }
            }));
        }
        d = d.children(lead).when(!b.words.is_empty(), |d| {
            let (size, weight) = font_of(style, t, t.typography.medium_weight);
            d.child(
                div()
                    .whitespace_nowrap()
                    .font_family(pm_design::TEXT_FONT)
                    .font_weight(FontWeight(weight))
                    .font_features(crate::kit::tabular())
                    .text_size(px(size))
                    .text_color(rgb(color))
                    .child(SharedString::from(b.words.clone())),
            )
        });
        if opens_under(b) || flat && b.act == Act::Open {
            d = d.child(div().absolute().right(px(CHEVRON_END)).child(symbol(
                "chevron.down",
                CHEVRON,
                Weight::Semibold,
                color,
                window,
            )));
        }
        if b.dot {
            d = d.child(
                div()
                    .absolute()
                    .top(px(5.))
                    .right(px(5.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(t.colors.accent)),
            );
        }
        if variants && enabled {
            let (opener, menu) = (id.clone(), b.menu.clone());
            let chevron = SharedString::from(format!("{id}.variants"));
            let shade = if kit.hovered(key(&chevron)) > 0.5 { inks.text } else { inks.secondary };
            let part = div()
                .id(chevron.clone())
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(CHEVRON + 2. * CHEVRON_END))
                .flex()
                .items_center()
                .justify_center()
                .role(gpui::Role::Button)
                .aria_label(format!("{} Options", b.name))
                .child(symbol("chevron.down", CHEVRON, Weight::Semibold, shade, window))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.menu(&opener, menu.clone(), window, cx, |command, this, _| this.chosen(&command));
                }));
            d = d.child(kit.track_hover(part, key(&chevron)));
            let (opener, menu) = (id.clone(), b.menu.clone());
            d = d
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| {
                        this.menu(&opener, menu.clone(), window, cx, |command, this, _| this.chosen(&command));
                    }),
                );
        }
        let d = d.children(self.ring(&focus, radius, t, window));
        self.placed(d, &id)
    }

    pub fn app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.host.upgrade() {
            super::menu_bar::open_at(&host, self.place("shell.toolbar.menu"), window, cx);
        }
    }

    /// The window's own buttons on one side of the bar.
    #[allow(clippy::too_many_arguments)]
    fn window_buttons(
        &mut self,
        side: &[Option<WindowButton>],
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        side.iter()
            .flatten()
            .filter_map(|button| {
                let (id, glyph, tip) = button_kind(*button, window)?;
                let button = *button;
                Some(
                    self.glyph_button(id, glyph, 14., tip, kit, inks, t, window, cx)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !press_button(button, window) {
                                this.close_window(cx);
                            }
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
    /// The window goes with every project in it, each asked about its changes.
    fn close_window(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.host.upgrade() else {
            return;
        };
        let own = host.borrow().number();
        cx.defer(move |_| tabs::route(own, "closeWindow"));
    }
}

/// What one of the desktop's buttons is now, its id, glyph and name, if this
/// window has it.
pub(super) fn button_kind(
    button: WindowButton,
    window: &Window,
) -> Option<(&'static str, &'static str, &'static str)> {
    let (can, full) = (window.window_controls(), window.is_fullscreen());
    Some(match button {
        WindowButton::Minimize if can.minimize && !full => ("shell.window.minimize", "minus", "Minimize"),
        WindowButton::Maximize if full => ("shell.window.fullscreen", "window.restore", "Leave Full Screen"),
        WindowButton::Maximize if can.maximize && window.is_maximized() => {
            ("shell.window.maximize", "window.restore", "Restore")
        }
        WindowButton::Maximize if can.maximize => ("shell.window.maximize", "window.maximize", "Maximize"),
        WindowButton::Close => ("shell.window.close", "xmark", "Close"),
        _ => return None,
    })
}
/// Does what `button` is for. What closing means is the window's own.
pub(super) fn press_button(button: WindowButton, window: &Window) -> bool {
    match button {
        WindowButton::Minimize => window.minimize_window(),
        WindowButton::Maximize if window.is_fullscreen() => window.toggle_fullscreen(),
        WindowButton::Maximize => window.zoom_window(),
        WindowButton::Close => return false,
    }
    true
}

/// A button that is its menu says so, when it has no words.
fn opens_under(b: &Button) -> bool {
    b.act == Act::Open && b.words.is_empty()
}
fn words_gap(b: &Button, seat: Seat) -> f32 {
    match b.lead {
        Lead::Ring(_) => WORDS_GAP,
        _ if seat == Seat::Flat => FLAT_GAP,
        Lead::Glyph => GLYPH_GAP,
    }
}
/// The size and weight of an item's words.
fn font_of(style: &ResolvedControlStyle, t: &Tokens, weight: f32) -> (f32, f32) {
    (style.font_size.unwrap_or(t.typography.label), style.font_weight.unwrap_or(weight))
}
/// The air at both ends of words that stand on a ground.
fn words_pad(style: &ResolvedControlStyle, t: &Tokens) -> f32 {
    let bare = !style.material.is_glass() && !style.wants_flat_native_replacement();
    if bare { 0. } else { style.padding_x.unwrap_or(t.space.sm) }
}
fn words_id(id: &str) -> SharedString {
    format!("shell.toolbar.words.{id}").into()
}
fn mount_id(target: &str) -> SharedString {
    format!("shell.toolbar.mount.{target}").into()
}
/// The ground of something flat: `fill`, its border, and a shadow only if its
/// style asks for one.
pub(super) fn flat_ground<E: Styled + FluentBuilder>(d: E, t: &Tokens, style: &ResolvedControlStyle, fill: Option<u32>) -> E {
    let d = d
        .rounded(px(style.radius))
        .when_some(fill, |d, fill| d.bg(rgb(fill)))
        .when(style.shadow == Some(true), |d| d.shadow(crate::kit::control_edge(t)));
    edged(d, style)
}
/// `d` with its style's border, if it has one.
fn edged<E: Styled>(d: E, style: &ResolvedControlStyle) -> E {
    match (style.border_color, style.border_width > 0.) {
        (Some(color), true) => d.border(px(style.border_width)).border_color(rgb(color)),
        _ => d,
    }
}
/// Between two buttons of one group.
fn group_gap(seat: Seat, style: &ResolvedControlStyle) -> f32 {
    if seat == Seat::Flat { style.gap.unwrap_or(FLAT_TOOLS) } else { GROUP_GAP }
}
/// What a menu adds to a flat button.
fn flat_opens(b: &Button, several: bool) -> f32 {
    match b.menu.is_empty() {
        true => 0.,
        false if several || !b.words.is_empty() => VARIANTS,
        false => FLAT_OPENS,
    }
}
/// The room of a button's glyph.
fn glyph_width(seat: Seat, t: &Tokens, style: &ResolvedControlStyle) -> f32 {
    if seat == Seat::Set { TOOL } else { seat.height(t, style) }
}
fn button_width(
    b: &Button,
    seat: Seat,
    several: bool,
    style: &ResolvedControlStyle,
    t: &Tokens,
    window: &Window,
) -> f32 {
    let flat = seat == Seat::Flat;
    let variants = match b.menu.is_empty() {
        _ if flat => flat_opens(b, several),
        true => 0.,
        false if b.act != Act::Open => VARIANTS,
        false if opens_under(b) => OPENS,
        false => 0.,
    };
    if b.words.is_empty() {
        let glyph = if flat && several { TOOL } else { glyph_width(seat, t, style) };
        let pad = if flat { 2. * style.padding_x.unwrap_or(0.) } else { 0. };
        return glyph + pad + variants;
    }
    let lead = match b.lead {
        Lead::Ring(_) => RING + words_gap(b, seat),
        Lead::Glyph if b.glyph.is_empty() => 0.,
        Lead::Glyph => points(&b.glyph, t) + words_gap(b, seat),
    };
    let (size, weight) = font_of(style, t, t.typography.medium_weight);
    let words = wide(&b.words, size, weight, window);
    let pad = if flat { style.padding_x.unwrap_or(FLAT_PAD) } else { WORDS_PAD };
    let whole = (2. * pad + lead + words).ceil() + variants;
    if flat { whole.max(flat_height(style, t)) } else { whole }
}

/// A share done as part of a ring; an arc going round while nobody knows it.
fn ring(share: Option<f32>, seconds: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let width = 1.75;
            let r = (f32::from(bounds.size.width) - width) / 2.;
            let at = |turn: f32| {
                let (sin, cos) = (turn * TAU).sin_cos();
                bounds.center() + point(px(r * sin), px(-r * cos))
            };
            let mut arc = |from: f32, part: f32, color: Rgba| {
                let mut path = PathBuilder::stroke(px(width));
                path.move_to(at(from));
                // Two halves: an arc that ends where it began is none.
                for step in [0.5, 1.] {
                    path.arc_to(point(px(r), px(r)), px(0.), false, true, at(from + part * step));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            arc(0., 0.9999, ink(color, 0.22));
            match share {
                Some(share) if share > 0. => arc(0., share.min(0.9999), rgb(color)),
                Some(_) => {}
                None => arc((seconds * 0.9).fract(), 0.28, rgb(color)),
            }
        },
    )
    .flex_none()
    .size(px(RING))
}

/// Where the three parts of the bar stand.
#[derive(Debug, PartialEq)]
pub(super) struct Layout {
    /// The room the title has.
    pub title: f32,
    pub center: f32,
    pub trailing: f32,
}
/// `from` and `to` are where the bar's own ends leave off, `after` the width
/// of what follows the title, `title` the least that has. The middle part
/// stands in the window's middle while the title and the trailing part leave
/// it that.
pub(super) fn layout(window: f32, [from, to]: [f32; 2], title: f32, after: f32, center: f32, trailing: f32) -> Layout {
    let right = to - trailing;
    if center == 0. {
        return Layout { title: (right - CLEAR - after - from).max(0.), center: right, trailing: right };
    }
    let least = from + title + after + CLEAR;
    let at = ((window - center) / 2.).min(right - CLEAR - center).max(least).round();
    Layout { title: (at - CLEAR - after - from).max(0.), center: at, trailing: right }
}

impl Render for Chrome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let Some(host) = self.host.upgrade() else {
            return div().into_any_element();
        };
        let host = host.borrow();
        let t = host.tokens.clone();
        let inks = Inks::of(&t, window.is_window_active());
        let kit = Kit::new(&t, &self.motion, |chrome: &mut Self| &mut chrome.motion, window, cx)
            .with_controls(&host.controls);
        self.stops.clear();
        self.turns = false;
        self.mounts.keep(&host.controls);
        let places = self.standing.places.take();
        if !places.is_empty() {
            self.were = places;
        }
        let control = t.metrics.control;
        let whole = f32::from(window.viewport_size().width);
        let buttons = cx.button_layout().unwrap_or_else(WindowButtonLayout::linux_default);

        // From the left: the desktop's buttons, the menu, Home.
        let mut x = SIDE;
        let mut row: Vec<(f32, AnyElement)> = vec![];
        for button in self.window_buttons(&buttons.left, &kit, &inks, &t, window, cx) {
            row.push((x, button));
            x += control + GAP;
        }
        if x > SIDE {
            x += GAP;
        }
        let menu = self
            .glyph_button("shell.toolbar.menu", "window.menu", 14., "Menu (F10)", &kit, &inks, &t, window, cx)
            .on_click(cx.listener(|this, _, window, cx| this.app_menu(window, cx)));
        row.push((x, menu.into_any_element()));
        x += control + GAP;
        // From the right: the desktop's buttons, or the last capsule as far in
        // as the panels under it.
        let count = self.window_buttons_on(&buttons.right, window) as f32;
        let ends = whole - SIDE - count * control - (count - 1.) * GAP;
        let to = if count > 0. { ends - SIDE } else { whole - t.metrics.dock_gap };

        // What there is room for.
        let zones = {
            let bar = host.bar.borrow();
            let state = host.menu_state.borrow();
            let bound = bind_panel_state(&host.controls, &bar.open_panels);
            let (menu, now) = (state.as_ref(), super::now());
            bar.zones(&Around { aside: host.aside(), menu, now, tokens: &t, controls: &bound })
        };
        self.wide = self.measure(zones.all(), &kit, window, cx);
        // Home and the title are one item: what its style and its place say
        // goes for both.
        let titled = zones.leading.contains(&Item::Title);
        let home = host.bar.borrow().over.home.clone().unwrap_or_default();
        let has_home = titled && home.visible != Some(false);
        let least = if titled { TITLE_MIN } else { 0. };
        let taken = if has_home { control + GAP } else { 0. };
        let (zones, away) = self.fold(zones, to - x - taken - least - 2. * CLEAR, &t, window);
        let mut shown: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for item in zones.all() {
            let controls = match item {
                Item::Group { buttons, .. } => buttons.iter().map(|b| b.id.clone()).collect(),
                Item::Words { id, .. } => vec![words_id(id).to_string()],
                Item::Mount { target, .. } => vec![mount_id(target).to_string()],
                Item::Title | Item::Space => continue,
            };
            shown.entry(item.id().to_owned()).or_default().extend(controls);
        }
        let shown = shown
            .into_iter()
            .chain([("home".to_owned(), vec!["shell.toolbar.home".to_owned()])])
            .chain([("title".to_owned(), vec![
                "shell.toolbar.project".to_owned(),
                "shell.toolbar.newProject".to_owned(),
                format!("shell.toolbar.tab.{}", host.number()),
            ])])
            .collect();
        self.standing.shown.replace(shown);
        let split = zones.leading.iter().position(|item| *item == Item::Title).unwrap_or(0);
        let mut after: Vec<Item> = zones.leading;
        let before: Vec<Item> = after.drain(..split).collect();
        after.retain(|item| *item != Item::Title);
        let more = if away.is_empty() { 0. } else { control + GAP };
        let center = self.spread(&zones.center, &t, window).width;
        let trailing = self.spread(&zones.trailing, &t, window).width + more;
        let after_width = if after.is_empty() { 0. } else { self.spread(&after, &t, window).width + SPACE_GAP };

        if !before.is_empty() {
            self.part(&before, x, &mut row, &kit, &inks, &t, window, cx);
            x += self.spread(&before, &t, window).width + SPACE_GAP;
        }
        // The tabs as they are styled, on glass if the title's style is that.
        let tab_style = resolve_tab_style(&t, &host.controls);
        self.tab_style = tab_style.wants_flat_native_replacement().then_some(tab_style);
        let declared = host.bar.borrow().declaration.clone();
        let glass = toolbar_style(&t, &host.controls, declared.as_deref(), "label", "title");
        let glass = Some(glass).filter(|style| titled && style.material.is_glass());
        let (from, place) = (x, row.len());
        let inset = if glass.is_some() { INSET } else { 0. };
        x += inset;
        let plain = inks;
        let inks = match &self.tab_style {
            Some(style) => Inks {
                text: tab_text(style, true).unwrap_or(plain.text),
                secondary: tab_text(style, false).unwrap_or(plain.secondary),
                ..plain
            },
            None => plain,
        };
        if has_home {
            let command = home.command.clone().filter(|c| is_protected_command(c).is_none());
            let tip = home.tooltip.as_deref().unwrap_or("Home");
            let icon = home.icon.as_deref().unwrap_or("house");
            let button = self
                .glyph_button("shell.toolbar.home", icon, 14., tip, &kit, &inks, &t, window, cx)
                .map(|d| match &self.tab_style {
                    Some(style) => {
                        let over = kit.hovered(key("shell.toolbar.home")) > 0.5;
                        let fill = tab_fill(style, host.home.get(), over);
                        flat_ground(d, &t, style, fill)
                    }
                    None => d.when(host.home.get(), |d| d.bg(ink(tab::ink(t.scheme), inks.fill))),
                })
                .on_click(cx.listener(move |this, _, _, _| match &command {
                    Some(command) => this.chosen(command),
                    None => this.send("projects", vec![]),
                }));
            row.push((x, button.into_any_element()));
            x += control + GAP;
        }

        let at = layout(whole, [x, to - inset], least, after_width, center, trailing);
        let used = if titled {
            let (title, used) = self.title(&host, at.title, &kit, &inks, window, cx);
            row.push((x, title));
            used + inset
        } else {
            0.
        };
        if let Some(style) = &glass {
            let under = ground(div(), &t, style, capsule_height(&t));
            let under = under.w(px(x + used - from)).h(px(capsule_height(&t))).opacity(style.opacity);
            row.insert(place, (from, under.into_any_element()));
        }
        let inks = plain;
        let gap = if titled { SPACE_GAP } else { 0. };
        self.part(&after, x + used + gap, &mut row, &kit, &inks, &t, window, cx);
        self.part(&zones.center, at.center, &mut row, &kit, &inks, &t, window, cx);
        self.part(&zones.trailing, at.trailing + more, &mut row, &kit, &inks, &t, window, cx);
        if !away.is_empty() {
            let rows = {
                let values = self.mounts.values.borrow();
                toolbar::rows(&away, |spec| mounts::rows(spec, &kit, &values))
            };
            let button = self
                .glyph_button("shell.toolbar.more", "ellipsis", 14., "More", &kit, &inks, &t, window, cx)
                .on_click(cx.listener({
                    let rows = rows.clone();
                    move |this, _, window, cx| {
                        this.menu("shell.toolbar.more", rows.clone(), window, cx, |command, this, _| {
                            this.chosen(&command)
                        });
                    }
                }));
            self.says("More", rows, Use::Opens);
            row.push((at.trailing, button.into_any_element()));
        }
        let mut x = ends;
        for button in self.window_buttons(&buttons.right, &kit, &inks, &t, window, cx) {
            row.push((x, button));
            x += control + GAP;
        }

        self.handles.retain(|id, _| self.stops.iter().any(|stop| stop.id == *id));
        if self.last.as_ref().is_some_and(|id| !self.stops.iter().any(|stop| stop.id == *id)) {
            self.last = None;
        }
        self.keep_turning(cx);
        self.bar(row, height(&t), cx).into_any_element()
    }
}

impl Chrome {
    /// How many of `side`'s buttons there are to draw.
    fn window_buttons_on(&self, side: &[Option<WindowButton>], window: &Window) -> usize {
        side.iter().flatten().filter(|button| button_kind(**button, window).is_some()).count()
    }
    /// What stays in the bar with `room` for it, and what goes into its menu.
    fn fold(&self, zones: Zones, room: f32, t: &Tokens, window: &Window) -> (Zones, Vec<Item>) {
        let all: Vec<&Item> = zones.all().collect();
        let widths: Vec<(&str, f32)> = all
            .iter()
            .map(|item| {
                // As wide as it can come to stand, its capsule and gap with it.
                match item {
                    Item::Group { id, buttons, style } => {
                        // One button is its own capsule.
                        let (seat, around) = match buttons.len() > 1 {
                            _ if style.wants_flat_native_replacement() => (Seat::Flat, 0.),
                            true => (Seat::Set, 2. * INSET),
                            false => (Seat::Alone, 0.),
                        };
                        (id.as_str(), self.width(item, seat, t, window) + around + SPACE_GAP)
                    }
                    Item::Words { .. } => ("title", self.width(item, Seat::Alone, t, window) + SPACE_GAP),
                    // What is mounted round the tabs isn't the tabs.
                    Item::Mount { id, .. } => {
                        let id = if id == "title" { "" } else { id.as_str() };
                        (id, self.width(item, Seat::Alone, t, window) + SPACE_GAP)
                    }
                    _ => ("title", 0.),
                }
            })
            .collect();
        let gone = toolbar::folded(&widths, room, t.metrics.control + GAP);
        if !gone.contains(&true) {
            return (zones, vec![]);
        }
        let mut at = 0;
        let mut away = vec![];
        let mut part = |items: Vec<Item>| {
            let mut kept = vec![];
            for item in items {
                if gone[at] { away.push(item) } else { kept.push(item) }
                at += 1;
            }
            toolbar::tidy(kept)
        };
        let zones = Zones {
            leading: part(zones.leading),
            center: part(zones.center),
            trailing: part(zones.trailing),
        };
        (zones, away)
    }
    /// The rings of an unknown share go round while there are any.
    fn keep_turning(&mut self, cx: &mut Context<Self>) {
        if !self.turns {
            self.turning = None;
        } else if self.turning.is_none() {
            self.turning = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(33)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }));
        }
    }
    /// The bar itself: what no control takes of it moves the window.
    fn bar(&self, row: Vec<(f32, AnyElement)>, height: f32, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("shell.toolbar")
            .role(gpui::Role::Toolbar)
            .aria_label("Toolbar")
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(height))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.held = e.click_count == 1;
                    if e.click_count == 2 && !window.is_fullscreen() {
                        window.zoom_window();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if this.press.is_none() {
                        window.show_window_menu(e.position);
                    }
                }),
            )
            .children(row.into_iter().map(|(x, element)| {
                div().absolute().top_0().bottom_0().left(px(x.round())).flex().items_center().child(element)
            }))
            .child(self.follow_press(cx))
    }
    /// What is pressed here hears the pointer wherever it goes until it is let
    /// go. Always listening: a tap is over before the next frame.
    fn follow_press(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let weak = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let this = weak.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = this.update(cx, |this, cx| {
                            if std::mem::take(&mut this.held) && e.dragging() && !window.is_fullscreen() {
                                window.start_window_move();
                            }
                            this.carry(e.position, cx);
                        });
                    }
                });
                let this = weak.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = this.update(cx, |this, cx| {
                            this.held = false;
                            this.release(window, cx);
                        });
                    }
                });
                let this = weak.clone();
                window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                    if phase.capture() && e.button == MouseButton::Right {
                        let put = this.update(cx, |this, cx| this.put_back(cx)).unwrap_or(false);
                        if put {
                            cx.stop_propagation();
                        }
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn the_tools_stand_in_the_windows_middle_while_they_can() {
        let wide = layout(1400., [80., 1300.], TITLE_MIN, 0., 200., 180.);
        assert_eq!(wide, Layout { title: 504., center: 600., trailing: 1120. });
        // The trailing part comes near: the tools make room on their left.
        let near = layout(800., [60., 700.], TITLE_MIN, 0., 200., 260.);
        assert_eq!(near.center, 440. - CLEAR - 200.);
        // The title keeps a name's width.
        let tight = layout(600., [80., 500.], TITLE_MIN, 0., 200., 120.);
        assert_eq!((tight.center, tight.title), (80. + TITLE_MIN + CLEAR, TITLE_MIN));
    }
    #[::core::prelude::v1::test]
    fn single_glyphs_share_a_capsule_and_a_set_has_its_own() {
        let button = |words: &str| Button { words: words.into(), ..Button::new("one", "plus", "One") };
        let tokens = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
        let group = |id: &str, buttons: Vec<Button>| {
            Item::Group { id: id.into(), buttons, style: ResolvedControlStyle::unmodified(&tokens) }
        };
        let items = [
            group("tools", vec![button(""), button("")]),
            group("export", vec![button("Export")]),
            group("sync", vec![button("")]),
            group("library", vec![button("")]),
            Item::Space,
            group("settings", vec![button("")]),
        ];
        let seats: Vec<Seat> = (0..items.len()).map(|i| seat(&items, i)).collect();
        assert_eq!(seats, [Seat::Set, Seat::Alone, Seat::Row, Seat::Row, Seat::Alone, Seat::Alone]);
        let all = spread(&items, &[70., 80., 28., 28., 0., 36.]);
        // 78 of tools, 80 of words, 70 of two glyphs, and one alone.
        assert_eq!(all.at, [4., 86., 178., 212., 244., 252.]);
        assert_eq!(all.capsules, [(0., 78., 0), (174., 70., 3)]);
        assert_eq!(all.width, 288.);
    }
    #[::core::prelude::v1::test]
    fn without_tools_the_title_has_the_whole_room() {
        assert_eq!(layout(1000., [80., 900.], TITLE_MIN, 0., 0., 60.).title, 840. - CLEAR - 80.);
    }
}
