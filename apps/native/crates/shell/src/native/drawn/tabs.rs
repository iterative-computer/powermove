//! The open projects in the title bar. In Tabs mode a window holds a group of
//! editors that take turns in it: Home, a scrolling row of tabs, the whole
//! list once they no longer fit, New Project. In Separate Windows the bar
//! names the one project, with its menu, its branch and its state.
use super::super::{shared::*, tab_layout::*, toolbar_style::tab_fill};
use super::{
    Host, OPEN,
    title_bar::{Chrome, flat_ground},
};
use crate::{
    kit::{Kit, ink, key},
    motion::animate,
    symbol::{Weight, symbol},
};
use gpui::{prelude::*, *};
use pm_design::{Tokens, motion::Preset, tab};
use std::{cell::RefCell, rc::Rc};

/// An edited project's dot before its title, and the space after it.
const DOT: f32 = 6.;
const DOT_GAP: f32 = 6.;
/// How far the pointer travels on a tab before it is a drag, not a click.
const SLOP: f32 = 4.;
/// How far above or below the strip a dragged tab tears off.
const TEAR: f32 = 36.;
/// From a tab's end to where its title stops under the close button.
const CLOSE_ROOM: f32 = tab::CLOSE_PAD + tab::CLOSE + tab::GAP;
/// Between the name, the branch and the state of the one project.
const TITLE_JOIN: f32 = 12.;
const CHEVRON: f32 = 9.;
/// Less than this of a cut off tab shows nothing of it, half as much again all.
const SLIVER: f32 = 48.;
/// How far one notch of a wheel scrolls the strip.
const WHEEL_LINE: f32 = 40.;

/// Editors that take turns in one window, in the order of their tabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Group {
    pub tabs: Vec<isize>,
    pub front: isize,
    /// How far its strip is scrolled, and the tab it was scrolled to show.
    offset: f32,
    shown: Option<isize>,
}
thread_local! {
    static RESTORED: RefCell<Vec<(isize, usize)>> = const { RefCell::new(Vec::new()) };
    static GROUPS: RefCell<Vec<Group>> = const { RefCell::new(Vec::new()) };
}

/// The number an editor's window goes by in the strips.
pub(super) fn number(window: AnyWindowHandle) -> isize {
    window.window_id().as_u64() as isize
}
/// A new editor window: a group of its own until it joins another.
pub(super) fn opened(number: isize) {
    GROUPS.with_borrow_mut(|groups| groups.push(Group::of(number)));
}
/// The editor is gone. Its system window went to the tab beside it
/// (`Window::set_heir`).
pub(super) fn closed(number: isize) {
    let (left, front) = GROUPS.with_borrow_mut(|groups| {
        let Some(group) = groups.iter_mut().find(|g| g.tabs.contains(&number)) else {
            return (vec![], None);
        };
        let shown = group.front == number;
        group.leave(number);
        let left = (group.tabs.clone(), Some(group.front).filter(|_| shown));
        groups.retain(|g| !g.tabs.is_empty());
        left
    });
    if let Some(front) = front.filter(|_| !left.is_empty()) {
        shown_now(front);
    }
    // Who comes next is another one now.
    if let Some(host) = left.first().and_then(|number| host_of(*number))
        && let Ok(host) = host.try_borrow()
    {
        host.later(|_, cx| trade(vec![], cx, |_| {}));
    }
    sync(left);
}
pub(super) fn window_of(number: isize) -> Option<AnyWindowHandle> {
    OPEN.with_borrow(|open| {
        open.iter().map(|one| one.window).find(|window| self::number(*window) == number)
    })
}
/// The session's id of the editor `number`, and back.
pub(super) fn id_of(number: isize) -> Option<u64> {
    OPEN.with_borrow(|open| {
        open.iter().find(|one| self::number(one.window) == number).map(|one| one.id.get())
    })
}
pub(super) fn with_id(id: u64) -> Option<isize> {
    OPEN.with_borrow(|open| {
        open.iter().find(|one| one.id.get() == id && id != 0).map(|one| number(one.window))
    })
}
fn host_of(number: isize) -> Option<Rc<RefCell<Host>>> {
    OPEN.with_borrow(|open| {
        open.iter().find(|one| self::number(one.window) == number)?.host.upgrade()
    })
}
pub(super) fn group_of(number: isize) -> Group {
    GROUPS
        .with_borrow(|groups| groups.iter().find(|g| g.tabs.contains(&number)).cloned())
        .unwrap_or_else(|| Group::of(number))
}
/// A command to the editor `number`, in its own queue.
pub(super) fn route(number: isize, command: &str) {
    OPEN.with_borrow(|open| {
        if let Some(one) = open.iter().find(|one| self::number(one.window) == number) {
            let (name, args) = command_and_args(command);
            let _ = one.sender.try_send(Command { name, args, token: None });
        }
    });
}
fn sync(numbers: impl IntoIterator<Item = isize>) {
    for number in numbers {
        route(number, "syncTabs");
        // The session records the order a relaunch puts them back in.
        route(number, "persistSession");
    }
}

impl Group {
    fn of(number: isize) -> Self {
        Self { tabs: vec![number], front: number, ..Self::default() }
    }
    /// The tab that shows when `number` goes: the one after it, or before.
    fn next(&self, number: isize) -> Option<isize> {
        let at = self.tabs.iter().position(|t| *t == number)?;
        self.tabs.get(at + 1).or(self.tabs.get(at.wrapping_sub(1))).copied()
    }
    fn leave(&mut self, number: isize) {
        if self.front == number {
            self.front = self.next(number).unwrap_or(0);
        }
        self.tabs.retain(|t| *t != number);
    }
}
/// `number` stands in `leader`'s group, at `at` or after the last tab.
fn join(groups: &mut Vec<Group>, leader: isize, number: isize, at: Option<usize>) -> bool {
    if groups
        .iter()
        .any(|g| g.tabs.contains(&leader) && g.tabs.contains(&number))
    {
        return false;
    }
    if !groups.iter().any(|g| g.tabs.contains(&leader)) {
        return false;
    }
    for group in groups.iter_mut().filter(|g| g.tabs.contains(&number)) {
        group.leave(number);
    }
    groups.retain(|g| !g.tabs.is_empty());
    let Some(group) = groups.iter_mut().find(|g| g.tabs.contains(&leader)) else {
        return false;
    };
    let at = at.unwrap_or(group.tabs.len()).min(group.tabs.len());
    group.tabs.insert(at, number);
    true
}
/// `number` moves `by` places along its strip; false at either end.
fn shift(groups: &mut [Group], number: isize, by: isize) -> bool {
    let Some(group) = groups.iter_mut().find(|g| g.tabs.contains(&number)) else {
        return false;
    };
    let from = group.tabs.iter().position(|t| *t == number).unwrap_or(0);
    let Some(to) = from
        .checked_add_signed(by)
        .filter(|to| *to < group.tabs.len() && *to != from)
    else {
        return false;
    };
    group.tabs.remove(from);
    group.tabs.insert(to, number);
    true
}
/// The tab `by` places after `number`'s, round and round.
fn beside(group: &Group, number: isize, by: isize) -> Option<isize> {
    let at = group.tabs.iter().position(|t| *t == number)? as isize;
    let count = group.tabs.len() as isize;
    (count > 1).then(|| group.tabs[(at + by).rem_euclid(count) as usize])
}

/// Trades the system windows of `pairs`, one after the other, once nobody has
/// any of them, then does `after`.
fn trade(
    pairs: Vec<(isize, isize)>,
    cx: &mut App,
    after: impl FnOnce(&mut App) + 'static,
) {
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            for (a, b) in pairs {
                if let (Some(a), Some(b)) = (window_of(a), window_of(b))
                    && let Err(error) = cx.exchange_windows(a, b)
                {
                    eprintln!("tabs: {error}");
                }
            }
            after(cx);
            let groups = GROUPS.with_borrow(Clone::clone);
            for group in groups {
                let heir = group.next(group.front).and_then(window_of);
                let Some(front) = window_of(group.front) else { continue };
                let _ = front.update(cx, |_, window, _| window.set_heir(heir));
            }
        });
    })
    .detach();
}
/// The tab `number` is the one its window shows now.
fn shown_now(number: isize) {
    if let Some(host) = host_of(number)
        && let Ok(host) = host.try_borrow()
    {
        host.say_title();
    }
    route(number, "shellTabShown");
}
fn forward(number: isize, cx: &mut App) {
    if let Some(window) = window_of(number) {
        let _ = window.update(cx, |_, window, _| window.activate());
    }
}

/// The window of its group shows the tab `number`, and comes forward.
pub(super) fn select(number: isize, cx: &mut App) {
    let before = GROUPS.with_borrow_mut(|groups| {
        let group = groups.iter_mut().find(|g| g.tabs.contains(&number))?;
        Some(std::mem::replace(&mut group.front, number))
    });
    let pairs = before.filter(|b| *b != number).map(|b| (b, number)).into_iter().collect::<Vec<_>>();
    let changed = !pairs.is_empty();
    trade(pairs, cx, move |cx| {
        if changed {
            shown_now(number);
        }
        forward(number, cx);
    });
    route(number, "syncTabs");
}
pub(super) fn select_beside(number: isize, by: isize, cx: &mut App) {
    if let Some(next) = beside(&group_of(number), number, by) {
        select(next, cx);
    }
}
pub(super) fn shift_tab(number: isize, by: isize, cx: &mut App) {
    if GROUPS.with_borrow_mut(|groups| shift(groups, number, by)) {
        trade(vec![], cx, |_| {});
        sync(group_of(number).tabs);
    }
}
/// `number` becomes a tab beside `leader`, and the one shown.
pub(super) fn join_group(leader: isize, number: isize, at: Option<usize>, cx: &mut App) {
    let old = group_of(number);
    let shown = group_of(leader).front;
    if !GROUPS.with_borrow_mut(|groups| join(groups, leader, number, at)) {
        return;
    }
    GROUPS.with_borrow_mut(|groups| {
        if let Some(group) = groups.iter_mut().find(|g| g.tabs.contains(&number)) {
            group.front = number;
        }
    });
    // The window it came from goes on with the tab beside it; without one it
    // is empty, and hides behind the tab that no longer shows.
    let stays = old.next(number).filter(|_| old.front == number);
    let mut pairs = vec![(number, shown)];
    pairs.extend(stays.map(|stays| (shown, stays)));
    let empty = old.tabs.len() == 1;
    trade(pairs, cx, move |cx| {
        if empty && let Some(window) = window_of(shown) {
            let _ = window.update(cx, |_, window, _| window.set_visible(false));
        }
        if let Some(stays) = stays {
            shown_now(stays);
        }
        shown_now(number);
        forward(number, cx);
    });
    sync(old.tabs.into_iter().chain(group_of(number).tabs));
}
fn only_home(number: isize) -> bool {
    host_of(number).is_some_and(|host| host.try_borrow().is_ok_and(|host| host.only_home()))
}
/// Every other window's tabs come into `number`'s, which goes on showing it.
/// A window with nothing but Home closes.
pub(super) fn merge_all(number: isize, cx: &mut App) {
    let others = GROUPS.with_borrow(|groups| {
        groups.iter().filter(|g| !g.tabs.contains(&number)).map(|g| g.tabs.clone()).collect::<Vec<_>>()
    });
    if others.is_empty() {
        return;
    }
    for tabs in others {
        match tabs[..] {
            [tab] if only_home(tab) => route(tab, "closeTab"),
            _ => tabs.into_iter().for_each(|tab| join_group(number, tab, None, cx)),
        }
    }
    select(number, cx);
}
/// "Open Projects In" changed: Tabs joins the windows into `number`'s,
/// Separate Windows gives every tab behind another a window of its own.
pub(super) fn follow_setting(number: isize, tabs: bool, cx: &mut App) {
    if tabs {
        return merge_all(number, cx);
    }
    let behind: Vec<isize> = GROUPS.with_borrow(|groups| {
        groups.iter().flat_map(|g| g.tabs.iter().copied().filter(|tab| *tab != g.front)).collect()
    });
    if behind.is_empty() {
        return;
    }
    for tab in behind {
        if only_home(tab) {
            route(tab, "closeTab");
        } else {
            detach(tab, cx);
        }
    }
    trade(vec![], cx, move |cx| forward(number, cx));
}
/// The place a restored tab had, kept until it joins its window again.
pub(super) fn set_restored_index(number: isize, index: usize) {
    RESTORED.with_borrow_mut(|restored| restored.push((number, index)));
}
/// A restored tab joins its window at its place, behind the one that shows.
pub(super) fn join_restored(leader: isize, number: isize, cx: &mut App) {
    let shown = group_of(leader).front;
    let place = |number: isize| {
        RESTORED.with_borrow(|r| r.iter().find(|(n, _)| *n == number).map_or(usize::MAX, |(_, at)| *at))
    };
    let own = place(number);
    let at = group_of(leader).tabs.iter().filter(|tab| place(**tab) < own).count();
    join_group(leader, number, Some(at), cx);
    select(shown, cx);
}
/// The tab `number` gets a window of its own, as large as the one it leaves.
pub(super) fn detach(number: isize, cx: &mut App) {
    let old = group_of(number);
    let Some(next) = old.next(number) else {
        return;
    };
    GROUPS.with_borrow_mut(|groups| {
        if let Some(group) = groups.iter_mut().find(|g| g.tabs.contains(&number)) {
            group.leave(number);
        }
        groups.push(Group::of(number));
    });
    let size = window_of(old.front)
        .and_then(|window| host_of(self::number(window)))
        .and_then(|host| host.try_borrow().ok().map(|host| host.size()));
    // One behind has a hidden system window of its own already.
    let pairs = if old.front == number { vec![(next, number)] } else { vec![] };
    let front = old.front == number;
    trade(pairs, cx, move |cx| {
        if front {
            shown_now(next);
        }
        if let Some(window) = window_of(number) {
            let _ = window.update(cx, |_, window, _| {
                if let Some([w, h]) = size {
                    window.resize(gpui::size(px(w), px(h)));
                }
                window.set_visible(true);
                window.activate();
            });
        }
        shown_now(number);
    });
    sync(old.tabs);
}
/// Every other tab of `number`'s strip is asked to close, each with its own
/// question about unsaved changes.
fn close_others(number: isize) {
    for other in group_of(number).tabs.into_iter().filter(|n| *n != number) {
        route(other, "closeOnlyTab");
    }
}
/// The keys every Linux desktop has for tabs. False: not one of them, or
/// there are no other tabs.
pub(super) fn key_down(host: &Rc<RefCell<Host>>, event: &KeyDownEvent, cx: &mut App) -> bool {
    let m = event.keystroke.modifiers;
    if !m.control || m.alt || m.platform {
        return false;
    }
    let own = host.borrow().number();
    if group_of(own).tabs.len() < 2 {
        return false;
    }
    match event.keystroke.key.as_str() {
        "tab" => select_beside(own, if m.shift { -1 } else { 1 }, cx),
        "pageup" if m.shift => shift_tab(own, -1, cx),
        "pagedown" if m.shift => shift_tab(own, 1, cx),
        "pageup" => select_beside(own, -1, cx),
        "pagedown" => select_beside(own, 1, cx),
        _ => return false,
    }
    true
}
/// What a tab says: its name, and how much of its start another tab shares,
/// which fades away.
fn tab_name(tab: &Tab, tabs: &[Tab]) -> (String, usize) {
    let (label, _) = tab_label(tab, tabs);
    match label.strip_prefix('…') {
        Some(rest) if tab.title.ends_with(rest) => (tab.title.clone(), tab.title.len() - rest.len()),
        _ => (label, 0),
    }
}

/// The pointer on a tab, from the press to the release.
pub(super) struct Press {
    number: isize,
    /// Its place in the strip, and where each tab stood when it was pressed.
    index: usize,
    stood: Vec<(isize, f32, f32)>,
    from: Point<Pixels>,
    at: Point<Pixels>,
    offset: f32,
    /// Where it would land.
    target: usize,
    dragging: bool,
    torn: bool,
    cancelled: bool,
}
impl Press {
    /// Where the carried tab stands in the strip, kept inside it.
    fn x(&self, offset: f32) -> f32 {
        let (_, home, width) = self.stood[self.index];
        let last = self.stood.last().map_or(0., |(_, x, w)| x + w - width);
        (home + f32::from(self.at.x - self.from.x) + offset - self.offset).clamp(0., last.max(0.))
    }
}
/// Where a tab carried to `x` lands: tabs are as wide as their titles, so it
/// changes places with a neighbour once the edge it leads with passes that
/// tab's middle.
fn landing(stood: &[(isize, f32, f32)], index: usize, x: f32) -> usize {
    let width = stood[index].2;
    stood
        .iter()
        .enumerate()
        .filter(|(i, (_, at, wide))| {
            let middle = at + wide / 2.;
            (*i < index && middle <= x) || (*i > index && middle < x + width)
        })
        .count()
}
/// The places of the tabs with a gap where the carried one would land.
fn places(stood: &[(isize, f32, f32)], index: usize, target: usize) -> Vec<f32> {
    let mut order: Vec<usize> = (0..stood.len()).filter(|i| *i != index).collect();
    order.insert(target.min(order.len()), index);
    let mut x = 0.;
    let mut places = vec![0.; stood.len()];
    for i in order {
        places[i] = x;
        x += stood[i].2 + tab::GAP;
    }
    places
}

/// How wide `text` is drawn in the bar.
pub(super) fn wide(text: &str, size: f32, weight: f32, window: &Window) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let mut font = font(pm_design::TEXT_FONT);
    font.weight = FontWeight(weight);
    let run = TextRun {
        len: text.len(),
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(SharedString::from(text.replace('\n', " ")), px(size), &[run])
            .width,
    )
}

/// A name that never ends in "…": where it has no room, or the close button
/// stands over its end (`close`, 0 to 1), it fades out. `skip` is what it
/// starts after, faded out at its start.
struct Name<'a> {
    text: &'a str,
    natural: f32,
    skip: f32,
    weight: f32,
    size: f32,
    color: Rgba,
}
impl Name<'_> {
    fn element(&self, width: f32, left: f32, close: f32) -> Div {
        let shown = self.natural - self.skip;
        let rest = if shown > width - left - tab::PAD {
            tab::CLOSE_PAD
        } else {
            tab::PAD
        };
        let right = rest + (CLOSE_ROOM - rest) * close;
        let hidden = shown - (width - left - right);
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left))
            .right(px(right))
            .flex()
            .items_center()
            .overflow_hidden()
            .when(hidden > 0. || self.skip > 0., |d| {
                d.overflow_fade(Edges {
                    left: px(self.skip.min(tab::FADE)).into(),
                    right: px((hidden.max(0.) * 4.).min(tab::FADE)).into(),
                    top: px(0.).into(),
                    bottom: px(0.).into(),
                })
            })
            .child(
                div()
                    .flex_none()
                    .ml(px(-self.skip))
                    .whitespace_nowrap()
                    .font_family(pm_design::TEXT_FONT)
                    .font_weight(FontWeight(self.weight))
                    .text_size(px(self.size))
                    .text_color(self.color)
                    .child(SharedString::from(self.text.to_owned())),
            )
    }
}

/// The inks of the bar in a window in front and in one behind.
#[derive(Clone, Copy)]
pub(super) struct Inks {
    pub text: u32,
    pub secondary: u32,
    pub fill: f32,
}
impl Inks {
    pub fn of(t: &Tokens, active: bool) -> Self {
        let c = &t.colors;
        if active {
            Self {
                text: c.text,
                secondary: c.secondary,
                fill: tab::FILL,
            }
        } else {
            Self {
                text: c.secondary,
                secondary: c.muted,
                fill: tab::FILL_INACTIVE,
            }
        }
    }
}

/// One cell of the row: a project's tab or an open page.
#[derive(Clone)]
struct Cell {
    /// The editor it belongs to, and which of its pages it is.
    number: isize,
    page: Option<usize>,
    title: String,
    name: String,
    natural: f32,
    skip: f32,
    lead: f32,
    width: f32,
    selected: bool,
    edited: bool,
    attention: bool,
    tip: String,
}
impl Cell {
    fn id(&self) -> SharedString {
        match self.page {
            Some(page) => format!("shell.toolbar.page.{}.{page}", self.number).into(),
            None => format!("shell.toolbar.tab.{}", self.number).into(),
        }
    }
}

/// What a group's strip shows, from every editor in it.
pub(super) struct Shown {
    pub tabs: Vec<Tab>,
    /// The tabs whose projects ask something.
    asking: Vec<isize>,
    pages: Vec<(isize, usize, String, bool)>,
}
pub(super) fn shown(host: &Host) -> Shown {
    let own = host.number();
    let group = group_of(own);
    let mut tabs = Vec::new();
    let mut asking = vec![];
    let mut others = Vec::new();
    for number in &group.tabs {
        let facts = if *number == own {
            Some(host.facts())
        } else {
            host_of(*number).and_then(|h| h.try_borrow().ok().map(|h| h.facts()))
        };
        let Some(facts) = facts else { continue };
        if *number != own {
            others.push((*number, facts.pages));
        }
        if facts.attention {
            asking.push(*number);
        }
        // An editor with no project is Home, not a project: never a tab.
        if let Some(title) = facts.project {
            tabs.push(Tab {
                window: *number,
                title,
                edited: facts.edited,
                selected: *number == own && !host.aside(),
                file: facts.file,
            });
        }
    }
    let own_pages = host.pages.borrow();
    let pages = strip_pages(own, &own_pages.0, own_pages.1, &others);
    Shown { tabs, asking, pages }
}
/// What an editor's tab shows of it.
pub(super) struct Facts {
    /// The project's name, if there is one.
    pub project: Option<String>,
    pub edited: bool,
    pub file: Option<String>,
    pub attention: bool,
    pub pages: Vec<(String, String)>,
}

impl Chrome {
    /// What the bar says is open, `room` wide at most, and how wide it is.
    pub(super) fn title(
        &mut self,
        host: &Host,
        room: f32,
        kit: &Kit,
        inks: &Inks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let several = group_of(host.number()).tabs.len() > 1;
        // One project behind Home: the way back to it.
        let (back, taken) = match host.back().filter(|_| !several) {
            Some(name) => {
                let (back, width) = self.way_back(&name, room, kit, inks, &host.tokens, window, cx);
                (Some(back), width + tab::GAP)
            }
            None => (None, 0.),
        };
        let (title, width) = if several || crate::tabs_mode() {
            self.tab_strip(host, (room - taken).max(0.), kit, inks, window, cx)
        } else {
            self.project_name(host, (room - taken).max(0.), kit, inks, window, cx)
        };
        let row = div().flex().flex_none().items_center().gap(px(tab::GAP)).children(back).child(title);
        (row.into_any_element(), taken + width)
    }

    /// Back from Home to the project behind it.
    #[allow(clippy::too_many_arguments)]
    fn way_back(
        &mut self,
        name: &str,
        room: f32,
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let id = SharedString::from("shell.toolbar.backToProject");
        let focus = self.stop(&id, cx);
        let (size, weight, pad) = (t.typography.title, t.typography.regular_weight, t.space.md);
        let natural = wide(name, size, weight, window);
        let width = (2. * pad + CHEVRON + DOT_GAP + natural).ceil().min(tab::MAX).min(room);
        let text = (width - 2. * pad - CHEVRON - DOT_GAP).max(0.);
        let name_of = Name { text: name, natural, skip: 0., weight, size, color: rgb(inks.secondary) };
        let button = div()
            .id(id.clone())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(DOT_GAP))
            .h(px(t.metrics.control))
            .w(px(width))
            .px(px(pad))
            .rounded(px(t.metrics.control_radius))
            .role(Role::Button)
            .aria_label(format!("Back to {name}"))
            .track_focus(&focus)
            .tooltip(kit.tooltip(format!("Back to {name}")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, _| this.send("leaveHome", vec![])));
        let button = kit
            .wash(button, key(&id), t.metrics.control_radius)
            .child(symbol("chevron.left", CHEVRON, Weight::Medium, inks.secondary, window))
            .child(
                div()
                    .flex_none()
                    .w(px(text))
                    .overflow_hidden()
                    .when(natural > text + 0.5, |d| d.overflow_fade(fade_end()))
                    .child(name_of.line()),
            )
            .children(self.ring(&focus, t.metrics.control_radius, t, window));
        (self.placed(button, &id).into_any_element(), width)
    }

    /// The strip, `room` wide at most, and how wide it is.
    pub(super) fn tab_strip(
        &mut self,
        host: &Host,
        room: f32,
        kit: &Kit,
        inks: &Inks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let t = host.tokens.clone();
        let (height, size) = (t.metrics.control, t.typography.title);
        let weight = t.typography.regular_weight;
        let own = host.number();
        let Shown { tabs, asking, pages } = shown(host);
        // A lone tab would only repeat the way back from Home.
        let tabs = if host.back().is_some() && tabs.len() == 1 {
            vec![]
        } else {
            tabs
        };
        let mut cells: Vec<Cell> = tabs
            .iter()
            .map(|tab| {
                let (name, from) = tab_name(tab, &tabs);
                let attention = asking.contains(&tab.window);
                let natural = wide(&name, size, weight, window);
                let skip = wide(&name[..from], size, weight, window);
                let lead = tab::PAD
                    + if tab.edited || attention {
                        DOT + DOT_GAP
                    } else {
                        0.
                    };
                Cell {
                    number: tab.window,
                    page: None,
                    width: (lead + natural - skip + tab::PAD).ceil().min(tab::MAX),
                    title: tab.title.clone(),
                    name,
                    natural,
                    skip,
                    lead,
                    selected: tab.selected,
                    edited: tab.edited,
                    attention,
                    tip: tab_tooltip(tab),
                }
            })
            .collect();
        let projects = cells.len();
        cells.extend(pages.into_iter().map(|(number, page, title, selected)| {
            let natural = wide(&title, size, weight, window);
            Cell {
                number,
                page: Some(page),
                width: (2. * tab::PAD + natural + tab::CLOSE).ceil().min(tab::MAX),
                name: title.clone(),
                tip: title.clone(),
                title,
                natural,
                skip: 0.,
                lead: tab::PAD,
                selected,
                edited: false,
                attention: false,
            }
        }));
        let layout = TabLayout::new(
            cells.iter().map(|c| f64::from(c.width)),
            f64::from((room - height - tab::GAP).max(0.)),
            f64::from(height),
        );
        let mut x = 0.;
        let stood: Vec<(isize, f32, f32)> = cells
            .iter()
            .map(|c| {
                let at = x;
                x += c.width + tab::GAP;
                (c.number, at, c.width)
            })
            .collect();

        // The shown tab comes into view when it changes or the room does.
        let mut group = group_of(own);
        let active = cells.iter().position(|c| c.selected);
        let key_of = |i: usize| cells[i].page.map_or(cells[i].number, |p| -1 - p as isize);
        let mut offset = f64::from(group.offset);
        if self.press.is_none()
            && (group.shown != active.map(key_of) || self.strip.is_none_or(|s| s.viewport != layout.viewport))
            && let Some(i) = active
        {
            offset = layout.reveal(offset, f64::from(stood[i].1), f64::from(stood[i].2));
        }
        offset = offset.clamp(0., layout.limit());
        group.offset = offset as f32;
        group.shown = active.map(key_of);
        self.strip = Some(layout);
        let offset = group.offset;
        GROUPS.with_borrow_mut(|groups| {
            if let Some(g) = groups.iter_mut().find(|g| g.tabs.contains(&own)) {
                (g.offset, g.shown) = (group.offset, group.shown);
            }
        });

        // A carried tab, and the gap it would land in.
        if self
            .press
            .as_ref()
            .is_some_and(|p| p.stood.len() != projects || p.index >= projects)
        {
            self.press = None;
        }
        let carried = self
            .press
            .as_ref()
            .filter(|p| p.dragging && !p.cancelled)
            .map(|p| (p.index, p.target, p.x(offset), p.torn));
        let mut at: Vec<f32> = stood.iter().map(|s| s.1).collect();
        if let Some((index, target, ..)) = carried {
            at[..projects].copy_from_slice(&places(&stood[..projects], index, target));
        }
        let spring = (!t.accessibility.reduce_motion).then(|| t.spring(Preset::Layout));
        let gliding = carried.is_some() || self.settling.is_some();
        let mut row = div()
            .relative()
            .h(px(height))
            .w(px(layout.document as f32))
            .flex_none();
        let mut lifted = None;
        for (i, cell) in cells.iter().enumerate() {
            let held = carried.filter(|c| c.0 == i && cell.page.is_none());
            let place = key(&format!("tab.place.{}.{:?}", cell.number, cell.page));
            let to = held.map_or(at[i], |c| c.2);
            let x = match spring {
                Some(spring) if gliding && held.is_none() => {
                    animate(&self.motion.values, place, to, spring)
                }
                _ => animate(&self.motion.values, place, to, pm_design::motion::Spring::SNAP),
            };
            // Too little of a tab to read its name is left out.
            let seen = (x + cell.width).min(offset + layout.viewport as f32) - x.max(offset);
            let clear = ((seen - SLIVER) / (SLIVER / 2.)).clamp(0., 1.);
            let element = self
                .cell(cell, i, x, held.map(|c| c.3), &stood[..projects], kit, inks, &t, window, cx)
                .when(held.is_none() && seen < cell.width && clear < 1., |d| d.opacity(clear))
                .into_any_element();
            if held.is_some() {
                lifted = Some(element);
            } else {
                row = row.child(element);
            }
        }
        let row = row.children(lifted);
        if self.settling.is_some()
            && !self.motion.values.borrow().values().any(|v| v.moving())
        {
            self.settling = None;
        }

        let mut strip = div().flex().flex_none().items_center().gap(px(tab::GAP));
        let mut width = 0.;
        if layout.viewport > 0. {
            let (left, right) = layout.fade(f64::from(offset));
            let bounds = self.strip_bounds.clone();
            strip = strip.child(
                div()
                    .id("shell.toolbar.tabs")
                    .role(Role::TabList)
                    .relative()
                    .flex_none()
                    .w(px(layout.viewport as f32))
                    .h(px(height))
                    .overflow_hidden()
                    .when(left > 0. || right > 0., |d| {
                        d.overflow_fade(Edges {
                            left: px(left as f32).into(),
                            right: px(right as f32).into(),
                            top: px(0.).into(),
                            bottom: px(0.).into(),
                        })
                    })
                    .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, _, cx| {
                        let delta = match e.delta {
                            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                            ScrollDelta::Lines(l) => (l.x * WHEEL_LINE, l.y * WHEEL_LINE),
                        };
                        this.scroll_strip(-if delta.0 != 0. { delta.0 } else { delta.1 });
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .child(div().absolute().left(px(-offset)).child(row)),
            );
            width += layout.viewport as f32 + tab::GAP;
        }
        if layout.menu {
            strip = strip.child(
                self.glyph_button("shell.toolbar.tabs.all", "chevron.down", 10., "All Projects", kit, inks, &t, window, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.all_tabs(window, cx))),
            );
            width += height + tab::GAP;
        }
        strip = strip.child(
            self.glyph_button("shell.toolbar.newProject", "plus", 12., "New Project", kit, inks, &t, window, cx)
                .on_click(cx.listener(|this, _, _, _| this.send("newProject", vec![]))),
        );
        (strip.into_any_element(), width + height)
    }

    /// Every open project in a menu: the strip shows only some.
    pub(super) fn all_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.host.upgrade() else {
            return;
        };
        let Shown { tabs, .. } = shown(&host.borrow());
        let rows = tabs
            .iter()
            .map(|tab| {
                let (name, from) = tab_name(tab, &tabs);
                MenuEntry::item(&name[from..], tab.window.to_string()).checked(tab.selected)
            })
            .collect();
        // Window ▸ Show All Tabs works even when every tab fits on the strip.
        let more = "shell.toolbar.tabs.all";
        let anchor = if self.place(more).is_some() { more } else { "shell.toolbar.menu" };
        self.menu(anchor, rows, window, cx, |number, _, cx| {
            if let Ok(number) = number.parse() {
                choose(number, cx);
            }
        });
    }

    /// The strip moves by `by`, as far as it goes; how far it went.
    fn scroll_strip(&mut self, by: f32) -> f32 {
        let Some(own) = self.host.upgrade().map(|h| h.borrow().number()) else {
            return 0.;
        };
        let limit = self.strip.map_or(0., |s| s.limit() as f32);
        GROUPS.with_borrow_mut(|groups| {
            groups
                .iter_mut()
                .find(|g| g.tabs.contains(&own))
                .map_or(0., |group| {
                    let was = group.offset;
                    group.offset = (was + by).clamp(0., limit);
                    group.offset - was
                })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn cell(
        &mut self,
        cell: &Cell,
        index: usize,
        x: f32,
        held: Option<bool>,
        stood: &[(isize, f32, f32)],
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = cell.id();
        let hover = key(&id);
        // Nothing lights up under a tab being carried.
        let over = if self.press.as_ref().is_some_and(|p| p.dragging) {
            0.
        } else {
            kit.hovered(hover)
        };
        let (c, height) = (&t.colors, t.metrics.control);
        let fill = if held.is_some() {
            tab::FILL_LIFTED
        } else if cell.selected {
            inks.fill
        } else {
            tab::FILL_HOVER * over
        };
        let shade = tab::ink(t.scheme);
        let own = self.tab_style.clone();
        let radius = own.as_ref().map_or(t.metrics.control_radius, |style| style.radius);
        let color = if cell.selected { inks.text } else { inks.secondary };
        let focus = self.stop(&id, cx);
        let close_id = SharedString::from(format!("{id}.close"));
        let close_over = kit.hovered(key(&close_id));
        let (number, page) = (cell.number, cell.page);
        let stood = stood.to_vec();
        let name = Name {
            text: &cell.name,
            natural: cell.natural,
            skip: cell.skip,
            weight: t.typography.regular_weight,
            size: t.typography.title,
            color: rgb(color),
        };
        let d = div()
            .id(id.clone())
            .absolute()
            .left(px(x))
            .w(px(cell.width))
            .h(px(height))
            .rounded(px(radius))
            // Carried over its neighbours, their names don't show through it.
            .when(held.is_some(), |d| d.bg(rgb(c.window)))
            .when(held == Some(true), |d| d.opacity(0.45))
            .role(Role::Tab)
            .aria_label(cell.title.clone())
            .aria_selected(cell.selected)
            .track_focus(&focus)
            .tooltip(kit.tooltip(cell.tip.clone()))
            .when(own.is_none() && fill > 0.002, |d| {
                d.child(div().absolute().inset_0().rounded(px(radius)).bg(ink(shade, fill)))
            })
            .children(own.map(|style| {
                let fill = tab_fill(&style, cell.selected || held.is_some(), over > 0.5);
                flat_ground(div().absolute().inset_0().opacity(style.opacity), t, &style, fill)
            }))
            .when(cell.edited || cell.attention, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(tab::PAD))
                        .top(px((height - DOT) / 2.))
                        .size(px(DOT))
                        .rounded_full()
                        .bg(rgb(if cell.attention { c.accent } else { inks.secondary })),
                )
            })
            .child(name.element(cell.width, cell.lead, over))
            .children(self.ring(&focus, radius, t, window))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                // A press of the mouse is `press`'s; this is the keyboard.
                if matches!(e, ClickEvent::Keyboard(_)) || page.is_some() {
                    this.choose_cell(number, page, cx);
                }
            }))
            .on_aux_click(cx.listener(move |this, e: &ClickEvent, _, _| {
                if e.is_middle_click() {
                    this.close_cell(number, page);
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        let d = kit.track_tab(d, hover);
        let d = if page.is_none() {
            d.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let offset = GROUPS.with_borrow(|groups| {
                        groups
                            .iter()
                            .find(|g| g.tabs.contains(&number))
                            .map_or(0., |g| g.offset)
                    });
                    this.press = Some(Press {
                        number,
                        index,
                        stood: stood.clone(),
                        from: e.position,
                        at: e.position,
                        offset,
                        target: index,
                        dragging: false,
                        torn: false,
                        cancelled: false,
                    });
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseUpEvent, window, cx| {
                    this.tab_menu(number, Bounds::new(e.position, Size::default()), window, cx);
                }),
            )
        } else {
            d
        };
        let d = self.placed(d, &id);
        // The close button is there while the pointer is on the tab, always
        // at the same place.
        d.when(over > 0.01, |d| {
            let button = div()
                .id(close_id.clone())
                .absolute()
                .right(px(tab::CLOSE_PAD))
                .top(px((height - tab::CLOSE) / 2.))
                .size(px(tab::CLOSE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.radius.xs))
                .opacity(over.min(1.))
                .bg(ink(shade, tab::FILL * close_over))
                .role(Role::Button)
                .aria_label(format!("Close {}", cell.title))
                .child(symbol("xmark", 9., Weight::Medium, inks.secondary, window))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_cell(number, page);
                }));
            d.child(kit.track_hover(button, key(&close_id)))
        })
    }

    fn choose_cell(&mut self, number: isize, page: Option<usize>, cx: &mut Context<Self>) {
        match page {
            Some(page) => {
                if group_of(number).front != number {
                    select(number, cx);
                }
                self.page(number, "showPage", page);
            }
            None => choose(number, cx),
        }
    }
    fn close_cell(&mut self, number: isize, page: Option<usize>) {
        match page {
            Some(page) => self.page(number, "closePage", page),
            None => route(number, "closeTab"),
        }
    }
    fn page(&self, number: isize, command: &str, page: usize) {
        route(number, &format!("{command}:{page}"));
    }

    /// Where the project is, its name, then the tab's own places.
    pub(super) fn tab_menu(
        &mut self,
        number: isize,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = host_of(number).map(|h| h.borrow().facts().file) else {
            return;
        };
        let group = group_of(number);
        let at = group.tabs.iter().position(|t| *t == number).unwrap_or(0);
        let several = group.tabs.len() > 1;
        let row = |label: &str, command: &str, enabled: bool| MenuEntry {
            enabled,
            ..MenuEntry::item(label, command)
        };
        let mut rows = if file.is_some() {
            vec![
                row("Show in Folder", "reveal", true),
                row("Copy Path", "copy", true),
                row("Rename…", "rename", true),
            ]
        } else {
            vec![row("Show in Home", "home", true), row("Rename…", "rename", true)]
        };
        rows.extend([
            MenuEntry::separator(),
            row("Close Tab", "close", true),
            row("Close Other Tabs", "closeOthers", several),
            MenuEntry::separator(),
            row("Move Tab Left", "left", at > 0),
            row("Move Tab Right", "right", at + 1 < group.tabs.len()),
            row("Move Tab to New Window", "out", several),
        ]);
        // Where a window can't be told what is under it (Wayland), this is
        // the way into another one's strip.
        let others: Vec<MenuEntry> = GROUPS
            .with_borrow(Clone::clone)
            .into_iter()
            .filter(|other| !other.tabs.contains(&number))
            .filter_map(|other| {
                let host = host_of(other.front)?;
                let name = host.try_borrow().ok()?.document.borrow().0.clone();
                Some(MenuEntry::item(name, format!("into:{}", other.front)))
            })
            .collect();
        if !others.is_empty() {
            rows.push(MenuEntry::submenu("Move Tab to Window", others));
        }
        super::popup::show_popup(rows, anchor, window, cx, move |command, _, cx| {
            match command.as_deref() {
                Some("reveal") => {
                    if let Some(file) = &file {
                        cx.reveal_path(std::path::Path::new(file));
                    }
                }
                Some("copy") => {
                    if let Some(file) = &file {
                        cx.write_to_clipboard(ClipboardItem::new_string(file.clone()));
                    }
                }
                Some("home") => {
                    select(number, cx);
                    route(number, "home");
                }
                Some("rename") => {
                    select(number, cx);
                    route(number, "renameProject");
                }
                Some("close") => route(number, "closeTab"),
                Some("closeOthers") => close_others(number),
                Some("left") => shift_tab(number, -1, cx),
                Some("right") => shift_tab(number, 1, cx),
                Some("out") => detach(number, cx),
                Some(into) => {
                    if let Some(leader) = into.strip_prefix("into:").and_then(|n| n.parse().ok()) {
                        join_group(leader, number, None, cx);
                    }
                }
                None => {}
            }
        });
    }

    /// The pointer moved with a tab in hand.
    pub(super) fn carry(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let own_offset = self
            .host
            .upgrade()
            .map_or(0., |h| group_of(h.borrow().number()).offset);
        let Some(press) = &mut self.press else {
            return;
        };
        if press.cancelled {
            return;
        }
        press.at = at;
        let by = at - press.from;
        let several = press.stood.len() > 1;
        press.torn = several && f32::from(by.y).abs() > TEAR;
        if !press.dragging {
            if f32::from(by.x).abs() < SLOP && !press.torn {
                return;
            }
            press.dragging = true;
        }
        press.target = landing(&press.stood, press.index, press.x(own_offset));
        self.edge_scroll(cx);
        cx.notify();
    }
    /// Held near an end of a strip that goes on, the strip scrolls under it.
    fn edge_scroll(&mut self, cx: &mut Context<Self>) {
        if self.edge_task.is_some() {
            return;
        }
        self.edge_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let going = this
                    .update(cx, |this, cx| {
                        let step = this.edge_step();
                        if step == 0. || this.scroll_strip(step) == 0. {
                            this.edge_task = None;
                            return false;
                        }
                        let offset = this
                            .host
                            .upgrade()
                            .map_or(0., |h| group_of(h.borrow().number()).offset);
                        if let Some(press) = &mut this.press {
                            press.target = landing(&press.stood, press.index, press.x(offset));
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !going {
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_micros(16_667))
                    .await;
            }
        }));
    }
    fn edge_step(&self) -> f32 {
        let (Some(press), Some(strip)) = (&self.press, self.strip_bounds.get()) else {
            return 0.;
        };
        if !press.dragging || press.torn || press.cancelled {
            return 0.;
        }
        self.strip.map_or(0., |s| s.drag_step(f32::from(press.at.x - strip.origin.x).into()) as f32)
    }
    /// The right button, or Escape, puts a carried tab back.
    pub(super) fn put_back(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(press) = self.press.as_mut().filter(|p| p.dragging && !p.cancelled) else {
            return false;
        };
        press.cancelled = true;
        self.settling = Some(press.number);
        cx.notify();
        true
    }
    /// The press ends: a click chooses the tab, a drag leaves it where it is.
    pub(super) fn release(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(press) = self.press.take() else {
            return;
        };
        cx.notify();
        if press.cancelled {
            return;
        }
        if !press.dragging {
            choose(press.number, cx);
            return;
        }
        if press.torn {
            // Let go over another window's strip it joins that window, where
            // windows know their place.
            let at = window.bounds().origin + press.at;
            match strip_under(at, press.number, cx) {
                Some(leader) => join_group(leader, press.number, None, cx),
                None => detach(press.number, cx),
            }
            return;
        }
        self.settling = Some(press.number);
        shift_tab(press.number, press.target as isize - press.index as isize, cx);
    }
}

/// A project's tab shows the project: Home or a page over it steps aside.
fn choose(number: isize, cx: &mut App) {
    if group_of(number).front != number {
        select(number, cx);
    }
    route(number, "leaveHome");
}
/// The window whose title bar is at `at` on the screen, except `number`'s own.
fn strip_under(at: Point<Pixels>, number: isize, cx: &mut App) -> Option<isize> {
    if cx.compositor_name() == "Wayland" {
        return None;
    }
    let own = group_of(number);
    let fronts: Vec<isize> = GROUPS.with_borrow(|g| g.iter().map(|g| g.front).collect());
    fronts
        .into_iter()
        .filter(|front| *front != own.front)
        .find(|front| {
            host_of(*front).is_some_and(|host| {
                host.try_borrow().is_ok_and(|host| {
                    let mut bounds = host.bounds.get();
                    bounds.size.height = px(super::title_bar::height(&host.tokens));
                    bounds.contains(&at)
                })
            })
        })
}

impl Chrome {
    /// The one project of the window: its name with every project job in one
    /// menu, its branch, and its state last, so that neither name moves as
    /// that comes and goes. A page by its own name; nothing on Home.
    pub(super) fn project_name(
        &mut self,
        host: &Host,
        room: f32,
        kit: &Kit,
        inks: &Inks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let t = host.tokens.clone();
        let bar = host.bar.borrow();
        let config = bar.over.project_title.clone().unwrap_or_default();
        let (pages, document) = (host.pages.borrow(), host.document.borrow());
        let page = pages.1.and_then(|i| pages.0.get(i)).map(|p| p.1.clone());
        let project = (!host.home.get() && config.visible != Some(false))
            .then(|| document.0.clone())
            .filter(|name| !name.is_empty());
        let (name, menu) = match (page, project) {
            (Some(page), _) => (page, false),
            (None, Some(name)) => (name, true),
            _ => return (div().into_any_element(), 0.),
        };
        let state = if menu && config.show_subtitle != Some(false) {
            document.1.clone()
        } else {
            String::new()
        };
        let branch = bar.branch.clone().filter(|_| menu);
        let working = menu && host.agent_status.working;
        drop((bar, pages, document));
        let (height, size) = (t.metrics.control, t.typography.title);
        let (semibold, medium) = (t.typography.display_weight, t.typography.medium_weight);
        let small = t.typography.label;
        let pad = t.space.md;
        let join = TITLE_JOIN - pad;
        let state_wide = wide(&state, small, t.typography.regular_weight, window);
        const MIN_BRANCH: f32 = 56.;
        let branch_wide = branch.as_ref().map_or(0., |(name, _)| {
            // A short name still needs the minimum width of the branch button.
            (2. * pad + 12. + t.space.xs + wide(name, small, medium, window) + CHEVRON + t.space.xs)
                .max(MIN_BRANCH)
        });
        let chevron = menu && config.show_chevron != Some(false);
        let tail = if chevron { CHEVRON + DOT_GAP } else { 0. };
        let dot = if working { DOT + DOT_GAP } else { 0. };
        let natural = wide(&name, size, semibold, window);
        let whole = (2. * pad + dot + natural + tail).ceil();
        // The state goes first where the bar is narrow, then the branch is
        // cut, and the name last.
        let shows_state = !state.is_empty() && whole + branch_wide + join + state_wide <= room;
        let state_wide = if shows_state { state_wide } else { 0. };
        let after = if shows_state { join + state_wide } else { 0. };
        let branch_wide = branch_wide.min((room - whole - after).max(0.));
        let branch_wide = if branch_wide < MIN_BRANCH { 0. } else { branch_wide.ceil() };
        let width = whole.min((room - branch_wide - after).max(tab::MIN)).floor();

        let id = SharedString::from("shell.toolbar.project");
        let focus = self.stop(&id, cx);
        let spoken = if state.is_empty() {
            name.clone()
        } else {
            format!("{name}, {state}")
        };
        let label = Name {
            text: &name,
            natural,
            skip: 0.,
            weight: semibold,
            size,
            color: rgb(inks.text),
        };
        let text_room = width - 2. * pad - dot - tail;
        let hidden = natural - text_room;
        let title = div()
            .id(id.clone())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(height))
            .w(px(width))
            .px(px(pad))
            .rounded(px(t.metrics.control_radius))
            .when_some(self.tab_style.as_ref(), |d, style| flat_ground(d, &t, style, style.flat_fill(None)))
            .aria_label(spoken)
            .when(working, |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(px(DOT))
                        .mr(px(DOT_GAP))
                        .rounded_full()
                        .bg(rgb(t.colors.accent)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(text_room.max(0.)))
                    .overflow_hidden()
                    .when(hidden > 0.5, |d| d.overflow_fade(fade_end()))
                    .child(label.line()),
            )
            .when(chevron, |d| {
                d.child(
                    div()
                        .flex_none()
                        .ml(px(DOT_GAP))
                        .child(symbol("chevron.down", CHEVRON, Weight::Medium, inks.secondary, window)),
                )
            });
        let title = if menu {
            let title = title
                .role(Role::Button)
                .track_focus(&focus)
                .tooltip(kit.tooltip(name.clone()))
                .children(self.ring(&focus, t.metrics.control_radius, &t, window))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| this.project_menu(window, cx)));
            self.placed(kit.wash(title, key(&id), t.metrics.control_radius), &id)
                .into_any_element()
        } else {
            title.into_any_element()
        };
        let mut used = width;
        let branch = branch.filter(|_| branch_wide > 0.).map(|(name, opens)| {
            used += branch_wide;
            let id = SharedString::from("shell.toolbar.branch");
            let focus = self.stop(&id, cx);
            let color = if opens { inks.secondary } else { inks.text };
            let natural = wide(&name, small, medium, window);
            let text_room = branch_wide - 2. * pad - 12. - CHEVRON - 2. * t.space.xs;
            let button = div()
                .id(id.clone())
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(t.space.xs))
                .h(px(height))
                .w(px(branch_wide))
                .px(px(pad))
                .rounded(px(t.metrics.control_radius))
                .role(Role::Button)
                .aria_label(format!("Branch: {name}"))
                .track_focus(&focus)
                .tooltip(kit.tooltip(name.clone()))
                .child(symbol("arrow.triangle.branch", 12., Weight::Medium, inks.secondary, window))
                .child(
                    div()
                        .flex_none()
                        .w(px(text_room.max(0.)))
                        .overflow_hidden()
                        .when(natural > text_room + 0.5, |d| d.overflow_fade(fade_end()))
                        .child(
                            Name {
                                text: &name,
                                natural,
                                skip: 0.,
                                weight: medium,
                                size: small,
                                color: rgb(color),
                            }
                            .line(),
                        ),
                )
                .child(symbol("chevron.down", CHEVRON, Weight::Medium, inks.secondary, window))
                .children(self.ring(&focus, t.metrics.control_radius, &t, window))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, _| this.send("sync.branches", vec![])));
            self.placed(kit.wash(button, key(&id), t.metrics.control_radius), &id)
        });
        let said = shows_state.then(|| {
            used += after;
            div()
                .flex_none()
                .ml(px(join))
                .whitespace_nowrap()
                .font_family(pm_design::TEXT_FONT)
                .text_size(px(small))
                .text_color(rgb(inks.secondary))
                .child(SharedString::from(state))
        });
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(height))
            .child(title)
            .children(branch)
            .children(said);
        (row.into_any_element(), used)
    }

    pub(super) fn project_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.host.upgrade() else {
            return;
        };
        let rows = {
            let host = host.borrow();
            let bar = host.bar.borrow();
            let recent = host
                .menu_state
                .borrow()
                .as_ref()
                .map(|s| s.recent.clone())
                .unwrap_or_default();
            project_menu_entries_with(
                &host.document.borrow().0,
                &recent,
                bar.over.project_menu.as_deref(),
            )
        };
        let rows = rows
            .into_iter()
            .map(|mut row| {
                if row.shortcut.is_none() {
                    row.shortcut = crate::menu::chord_for(&row.command);
                }
                row
            })
            .collect();
        self.menu("shell.toolbar.project", rows, window, cx, |row, this, _| {
            let (command, args) = command_and_args(&row);
            this.send(&command, args);
        });
    }
}
fn fade_end() -> Edges<AbsoluteLength> {
    Edges {
        left: px(0.).into(),
        right: px(tab::FADE).into(),
        top: px(0.).into(),
        bottom: px(0.).into(),
    }
}
impl Name<'_> {
    /// The words alone, on one line.
    fn line(&self) -> Div {
        div()
            .whitespace_nowrap()
            .font_family(pm_design::TEXT_FONT)
            .font_weight(FontWeight(self.weight))
            .text_size(px(self.size))
            .text_color(self.color)
            .child(SharedString::from(self.text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups(groups: &[&[isize]]) -> Vec<Group> {
        groups
            .iter()
            .map(|tabs| Group {
                tabs: tabs.to_vec(),
                front: tabs[0],
                ..Group::default()
            })
            .collect()
    }
    fn tabs(groups: &[Group]) -> Vec<Vec<isize>> {
        groups.iter().map(|g| g.tabs.clone()).collect()
    }

    #[::core::prelude::v1::test]
    fn a_joining_tab_leaves_its_window_and_an_empty_one_goes() {
        let mut g = groups(&[&[1, 2], &[3]]);
        assert!(join(&mut g, 1, 3, Some(1)));
        assert_eq!(tabs(&g), [vec![1, 3, 2]]);
        assert!(!join(&mut g, 1, 3, None), "already there");
        assert!(!join(&mut g, 9, 3, None), "no such window");
        assert_eq!(tabs(&g), [vec![1, 3, 2]]);
    }

    #[::core::prelude::v1::test]
    fn a_closed_front_tab_leaves_the_one_after_it_in_front() {
        let mut g = groups(&[&[1, 2, 3]]);
        g[0].front = 2;
        g[0].leave(2);
        assert_eq!(g[0].front, 3);
        g[0].leave(3);
        assert_eq!(g[0].front, 1, "the last one's neighbour is before it");
    }

    #[::core::prelude::v1::test]
    fn tabs_move_inside_the_strip_and_the_choice_goes_round() {
        let mut g = groups(&[&[1, 2, 3]]);
        assert!(!shift(&mut g, 1, -1));
        assert!(shift(&mut g, 1, 2));
        assert_eq!(tabs(&g), [vec![2, 3, 1]]);
        assert_eq!(beside(&g[0], 1, 1), Some(2));
        assert_eq!(beside(&g[0], 2, -1), Some(1));
        assert_eq!(beside(&groups(&[&[1]])[0], 1, 1), None);
    }

    #[::core::prelude::v1::test]
    fn a_carried_tab_changes_places_past_its_neighbours_middle() {
        let stood = [(1, 0., 100.), (2, 104., 60.), (3, 168., 140.)];
        assert_eq!(landing(&stood, 0, 0.), 0);
        assert_eq!(landing(&stood, 0, 33.), 0, "its end at 133, the middle at 134");
        assert_eq!(landing(&stood, 0, 35.), 1);
        assert_eq!(landing(&stood, 2, 51.), 1);
        assert_eq!(landing(&stood, 2, 40.), 0);
        assert_eq!(places(&stood, 0, 1), [64., 0., 168.]);
        assert_eq!(places(&stood, 0, 2), [208., 0., 64.]);
        assert_eq!(places(&stood, 1, 1), [0., 104., 168.]);
    }
}
