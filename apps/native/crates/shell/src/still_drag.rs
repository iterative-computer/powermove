//! What a panel drag draws over the still workspace: the tab in hand, the
//! strips it is over (their tabs make room for it), and where a panel let go
//! elsewhere would land.
use super::tab_strip::{Strip, TabFace, fade_sides};
use super::{Editor, Gesture, PanelDrag, TAB_EDGE_FADE, TAB_SPACING, positioned, tint};
use crate::{
    drag,
    kit::Recipes as _,
    layout::{DropTarget, Geometry, Rect, TabTrack, stacks},
};
use gpui::prelude::*;
use gpui::{App, Div, FontWeight, Window, div, px, rgb};
use pm_design::{
    Elevation, Scheme, Tokens,
    motion::{Animated, Clock, POINT_PRECISION, Spring, UNIT_PRECISION},
    tab,
};
use std::collections::HashMap;

const INSET: f32 = 2.;
const STROKE: f32 = 1.5;
const LINE_WIDTH: f32 = 2.;
/// A tab in hand stays in its strip until the pointer is this far off the
/// header: a hand moving along a strip never tears a tab out by accident.
const HOLD: f32 = 12.;
/// How far a press may stand from the end of the tab it carries.
const GRAB_END: f32 = 12.;
/// A strip scrolls this many times a second the distance the tab in hand is
/// held past its end.
const STRIP_SPEED: f32 = 12.;

/// A panel stack: its dock and its place in it.
pub(super) type Key = (usize, usize);

/// A strip a tab was carried out of or over, its tabs on their way to the
/// places they have while the tab is there.
#[derive(Clone)]
struct Lane {
    strip: Strip,
    /// Each tab's left edge (from the strip's start) and width.
    tabs: Vec<Animated<2>>,
    offset: f32,
}
/// Where the tab in hand stands in a strip.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Slot {
    pub key: Key,
    /// Its place among the strip's other tabs.
    pub at: usize,
}
/// The tab in hand, and everything it moves aside.
#[derive(Clone)]
pub(super) struct Carry {
    face: TabFace,
    /// The pointer's place on the tab when it was picked up.
    grab: (f32, f32),
    pub over: Option<Slot>,
    lanes: HashMap<Key, Lane>,
    width: Animated<1>,
    /// The tab's top left corner as last drawn, what is left of the way to
    /// the pointer, and whether it was in a strip.
    at: Option<(f32, f32)>,
    slack: Animated<2>,
    held: bool,
    /// 0 lying in a strip, 1 off it.
    lift: Animated<1>,
    /// The landing highlight's rect and its opacity.
    glow: Animated<5>,
    clock: Clock,
    started: bool,
}

/// The places of a strip's tabs along it, given their widths.
fn places(widths: &[f32]) -> Vec<f32> {
    let mut x = 0.;
    widths
        .iter()
        .map(|w| {
            let left = x;
            x += w + TAB_SPACING;
            left
        })
        .collect()
}
fn track(viewport: f32, widths: &[f32]) -> Vec<f32> {
    let gaps = TAB_SPACING * widths.len().saturating_sub(1) as f32;
    TabTrack::new(viewport - gaps, widths).widths
}
fn length(widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>() + TAB_SPACING * widths.len().saturating_sub(1) as f32
}

impl Strip {
    /// Where this strip is, in a header at `header`.
    fn rect(&self, header: Rect, t: &Tokens) -> Rect {
        Rect {
            x: header.x + self.left,
            y: header.y + (header.h - t.metrics.control) / 2.,
            w: self.viewport,
            h: t.metrics.control,
        }
    }
    /// The widths of the tabs other than `moving`, then `moving`'s own, with
    /// all of them in the strip.
    fn with(&self, moving: &TabFace) -> (Vec<f32>, f32) {
        let mut widths: Vec<f32> = self.others(&moving.id).map(TabFace::width).collect();
        widths.push(moving.width());
        let mut widths = track(self.viewport, &widths);
        let own = widths.pop().unwrap_or_default();
        (widths, own)
    }
    fn others<'a>(&'a self, moving: &'a str) -> impl Iterator<Item = &'a TabFace> {
        self.tabs.iter().filter(move |tab| tab.id != moving)
    }
}

impl Lane {
    fn new(strip: &Strip) -> Self {
        let widths = track(
            strip.viewport,
            &strip.tabs.iter().map(TabFace::width).collect::<Vec<_>>(),
        );
        let tabs = places(&widths)
            .into_iter()
            .zip(widths)
            .map(|(x, w)| {
                Animated::new(
                    [x + strip.lone.unwrap_or(0.), w],
                    Spring::SNAP,
                    POINT_PRECISION,
                )
            })
            .collect();
        Self {
            strip: strip.clone(),
            tabs,
            offset: strip.offset,
        }
    }
    /// Sends every tab to its place, with a gap at `gap` for the tab in hand.
    fn settle(&mut self, moving: &TabFace, gap: Option<usize>, spring: Spring) {
        let (mut widths, own) = self.strip.with(moving);
        if gap.is_none() {
            let natural: Vec<_> = self.strip.others(&moving.id).map(TabFace::width).collect();
            widths = track(self.strip.viewport, &natural);
        }
        let mut x = 0.;
        let mut rank = 0;
        for (tab, place) in self.strip.tabs.iter().zip(&mut self.tabs) {
            if tab.id == moving.id {
                continue;
            }
            if gap == Some(rank) {
                x += own + TAB_SPACING;
            }
            let to = [x, widths[rank]];
            if place.target != to {
                place.animate_to(to, spring);
            }
            x += widths[rank] + TAB_SPACING;
            rank += 1;
        }
    }
    fn end(&self, moving: &str) -> f32 {
        self.strip
            .tabs
            .iter()
            .zip(&self.tabs)
            .filter(|(tab, _)| tab.id != moving)
            .map(|(_, p)| p.value[0] + p.value[1])
            .fold(0., f32::max)
    }
}

impl Carry {
    pub(super) fn new(face: TabFace, grab: (f32, f32), at: Option<(f32, f32)>) -> Self {
        let width = face.width();
        Self {
            face,
            grab,
            over: None,
            lanes: HashMap::new(),
            width: Animated::new([width], Spring::SNAP, POINT_PRECISION),
            at,
            slack: Animated::new([0.; 2], Spring::SNAP, POINT_PRECISION),
            held: false,
            lift: Animated::new(
                [if at.is_some() { 0. } else { 1. }],
                Spring::SNAP,
                UNIT_PRECISION,
            ),
            glow: Animated::new([0.; 5], Spring::SNAP, UNIT_PRECISION),
            clock: Clock::default(),
            started: false,
        }
    }
    /// The tab's left edge along a strip at `rect` with the pointer at `x`,
    /// and its width there.
    fn along(&self, strip: &Strip, rect: Rect, x: f32) -> (f32, f32) {
        let (others, own) = strip.with(&self.face);
        let content = length(&others) + TAB_SPACING + own;
        let end = strip.free.max(content).min(rect.w);
        let left = x - self.grab.0.min(own - GRAB_END);
        (left.clamp(rect.x, (rect.x + end - own).max(rect.x)), own)
    }
}

impl PanelDrag {
    /// One tab in hand (a stack of one is its tab); a larger stack moves whole.
    fn single(&self) -> bool {
        !self.stack
            || self
                .original
                .find(&self.id)
                .is_some_and(|(d, g, _)| self.original.docks[d].groups[g].tabs.len() == 1)
    }
    /// The header of stack `key`, while all of it shows.
    fn header(&self, zones: &Geometry, key: Key, t: &Tokens) -> Option<Rect> {
        let p = zones.panels.iter().find(|p| (p.dock, p.group) == key)?;
        let header = zones.header_rect(p, t);
        zones
            .side_docks
            .get(&key.0)
            .is_none_or(|dock| {
                header.y >= dock.y - 0.5 && header.y + header.h <= dock.y + dock.h + 0.5
            })
            .then_some(header)
    }
    /// The strip the tab in hand is in, and its place there: the one whose
    /// slot is nearest the tab itself, not the pointer, so a tab changes
    /// places with a neighbour once it covers half of it.
    pub(super) fn slot(&self, zones: &Geometry, t: &Tokens) -> Option<Slot> {
        let carry = self.carry.as_ref()?;
        if !self.live || !self.single() || !stacks(&self.id) {
            return None;
        }
        let at = (f32::from(self.at.x), f32::from(self.at.y));
        let (d, g, _) = self.original.find(&self.id)?;
        let held = carry.over.map(|slot| slot.key);
        let reach = |key: Key| {
            let strip = self.strips.get(&key)?;
            // A lone panel over its own header is home already, and a folded
            // stack takes no other panel.
            if (key == (d, g) && strip.tabs.len() < 2)
                || (key != (d, g) && self.original.docks[key.0].groups[key.1].collapsed)
            {
                return None;
            }
            let header = self.header(zones, key, t)?;
            let by = if held == Some(key) { HOLD } else { 0. };
            let near = Rect {
                x: header.x - by,
                y: header.y - by,
                w: header.w + 2. * by,
                h: header.h + 2. * by,
            };
            near.contains(at.0, at.1).then_some((key, strip, header))
        };
        let (key, strip, header) = held
            .and_then(reach)
            .or_else(|| self.strips.keys().find_map(|key| reach(*key)))?;
        let rect = strip.rect(header, t);
        let (left, own) = carry.along(strip, rect, at.0);
        let offset = carry
            .lanes
            .get(&key)
            .map_or(strip.offset, |lane| lane.offset);
        let left = left - rect.x + offset;
        let (others, _) = strip.with(&carry.face);
        let slots = places(&[others, vec![own]].concat());
        let nearest = |a: &f32, b: &f32| (a - left).abs().total_cmp(&(b - left).abs());
        let at = (0..slots.len()).min_by(|&a, &b| nearest(&slots[a], &slots[b]))?;
        Some(Slot { key, at })
    }
    /// `slot` as a drop: its index among the stack's tabs as they were.
    pub(super) fn slot_target(&self, slot: Slot) -> DropTarget {
        let own = self.original.find(&self.id);
        let past_own = own.is_some_and(|(d, g, i)| (d, g) == slot.key && slot.at > i);
        DropTarget::Tab {
            dock: slot.key.0,
            group: slot.key.1,
            index: slot.at + usize::from(past_own),
        }
    }
    /// Scrolls the strip under the tab in hand while it is held against an
    /// end more tabs lie beyond. Returns whether there are.
    pub(super) fn scroll_strip(&mut self, zones: &Geometry, dt: f32, t: &Tokens) -> bool {
        let x = f32::from(self.at.x);
        let Some(slot) = self.carry.as_ref().and_then(|c| c.over) else {
            return false;
        };
        let Some(header) = self.header(zones, slot.key, t) else {
            return false;
        };
        let Some(carry) = &mut self.carry else {
            return false;
        };
        let Some(lane) = carry.lanes.get_mut(&slot.key) else {
            return false;
        };
        let rect = lane.strip.rect(header, t);
        let (others, own) = lane.strip.with(&carry.face);
        let most = (length(&others) + TAB_SPACING + own - rect.w).max(0.);
        let left = x - carry.grab.0.min(own - GRAB_END) - rect.x;
        let beyond = left.min(0.) + (left + own - rect.w).max(0.);
        lane.offset = (lane.offset + beyond * STRIP_SPEED * dt).clamp(0., most);
        (beyond < 0. && lane.offset > 0.) || (beyond > 0. && lane.offset < most)
    }
    /// Where every tab the drag moved was last drawn: its left edge along
    /// its strip and its panel's top. The tabs glide on from there.
    pub(super) fn tab_places(&self, zones: &Geometry) -> Vec<(String, (f32, f32))> {
        let Some(carry) = &self.carry else {
            return vec![];
        };
        let mut places = vec![];
        for (key, lane) in &carry.lanes {
            let Some(p) = zones.panels.iter().find(|p| (p.dock, p.group) == *key) else {
                continue;
            };
            let start = p.rect.x + lane.strip.left;
            for (tab, place) in lane.strip.tabs.iter().zip(&lane.tabs) {
                if tab.id != self.id {
                    places.push((tab.id.clone(), (start + place.value[0], p.rect.y)));
                }
            }
            if let Some((x, _)) = carry
                .at
                .filter(|_| carry.over.is_some_and(|s| s.key == *key))
            {
                places.push((self.id.clone(), (x + lane.offset, p.rect.y)));
            }
        }
        places
    }
    /// How far the strip the tab was let go in had scrolled.
    pub(super) fn strip_offset(&self) -> Option<f32> {
        let carry = self.carry.as_ref()?;
        Some(carry.lanes.get(&carry.over?.key)?.offset)
    }
}

/// Between which tabs a whole stack dragged over a header would land.
pub(super) fn tab_line(target: DropTarget, zones: &Geometry, t: &Tokens) -> Option<Rect> {
    let DropTarget::Tab { dock, group, index } = target else {
        return None;
    };
    let p = zones
        .panels
        .iter()
        .find(|p| (p.dock, p.group) == (dock, group))?;
    let header = zones.header_rect(p, t);
    let x = zones
        .tabs
        .get(&(dock, group))
        .and_then(|spans| {
            let before = spans.iter().rfind(|(i, ..)| *i < index);
            let after = spans.iter().find(|(i, ..)| *i >= index);
            match (before, after) {
                (Some((_, _, r)), Some((_, l, _))) => Some((r + l) / 2.),
                (Some((_, _, r)), None) => Some(r + TAB_SPACING / 2.),
                (None, Some((_, l, _))) => Some(l - TAB_SPACING / 2.),
                (None, None) => None,
            }
        })
        .unwrap_or(header.x + INSET);
    let half = LINE_WIDTH / 2.;
    let left = header.x + INSET;
    let right = (header.x + header.w - INSET - LINE_WIDTH).max(left);
    let height = t.metrics.hit.min(header.h);
    let line = Rect {
        x: (x - half).clamp(left, right),
        y: header.y + (header.h - height) / 2. + INSET,
        w: LINE_WIDTH,
        h: (height - 2. * INSET).max(0.),
    };
    Some(
        zones
            .side_docks
            .get(&dock)
            .map_or(line, |dock| line.intersection(*dock)),
    )
}

pub(super) fn slot(rect: Rect) -> Rect {
    Rect {
        x: rect.x + INSET,
        y: rect.y + INSET,
        w: (rect.w - 2. * INSET).max(0.),
        h: (rect.h - 2. * INSET).max(0.),
    }
}

impl PanelDrag {
    /// The tab picked up from its strip, or a lone panel's title as the tab
    /// it becomes, held where it was pressed.
    pub(super) fn pick_up(&self, t: &Tokens) -> Option<Carry> {
        if !self.live || !self.single() {
            return None;
        }
        let (d, g, i) = self.original.find(&self.id)?;
        let strip = self.strips.get(&(d, g))?;
        let rect = strip.rect(self.header(&self.geometry, (d, g), t)?, t);
        let i = strip
            .tabs
            .iter()
            .position(|tab| tab.id == self.id)
            .unwrap_or(i);
        let mut face = strip.tabs.get(i)?.clone();
        face.ink = tint(t.colors.text, 1.);
        let place = Lane::new(strip).tabs[i].value;
        let (x, y) = (rect.x + place[0] - strip.offset, rect.y);
        let most = (face.width() - GRAB_END).max(0.);
        let grab = (
            (f32::from(self.start.x) - x).clamp(GRAB_END.min(most), most),
            (f32::from(self.start.y) - y).clamp(0., t.metrics.control),
        );
        Some(Carry::new(face, grab, Some((x, y))))
    }
}

impl Editor {
    /// What a drag carries that was not picked up from a strip: a pill with
    /// the panel's (or its whole stack's) name.
    fn named_pill(&self, drag: &PanelDrag, w: &Window, cx: &App) -> Carry {
        let t = &self.tokens;
        let title = self.moving_name(&drag.original, &drag.id, drag.stack, &self.panels(cx));
        let size = t.typography.title;
        let face = TabFace {
            id: drag.id.clone(),
            content: super::measure_tab_text(&title, size, FontWeight::NORMAL, w),
            title: title.into(),
            icon: None,
            badge: None,
            ink: tint(t.colors.text, 1.),
            size,
            weight: FontWeight::NORMAL,
        };
        // A panel dragged in from a window of its own shows beside the
        // pointer; a stack is held by its name.
        let grab = if drag.live {
            (tab::PAD, t.metrics.control / 2.)
        } else {
            (-drag::CHIP_OFFSET, -drag::CHIP_OFFSET)
        };
        Carry::new(face, grab, None)
    }

    pub(super) fn drag_overlay(&mut self, w: &mut Window, cx: &App) -> Option<Div> {
        let fresh = match &self.gesture {
            Some(Gesture::Panel(d)) if d.moved => {
                d.carry.is_none().then(|| self.named_pill(d, w, cx))
            }
            _ => return None,
        };
        let t = &self.tokens;
        let (m, c) = (&t.metrics, &t.colors);
        let radius = t.radius.nested(m.panel_radius, (m.header - m.control) / 2.);
        let Some(Gesture::Panel(d)) = &mut self.gesture else {
            return None;
        };
        let mut carry = fresh.or_else(|| d.carry.take())?;
        let zones = Self::drag_zones(d);
        let spring = drag::move_spring(t);
        let dt = carry.clock.tick(drag::now());
        let mut overlay = div().absolute().top_0().left_0().size_full();

        // The strips: the one the tab came from closes up behind it, and the
        // one it is over makes room.
        let source = d.original.find(&d.id).map(|(dock, group, _)| (dock, group));
        let torn = source.filter(|key| {
            d.live && d.single() && d.strips.get(key).is_some_and(|s| s.tabs.len() > 1)
        });
        for key in torn.into_iter().chain(carry.over.map(|slot| slot.key)) {
            if let (None, Some(strip)) = (carry.lanes.get(&key), d.strips.get(&key)) {
                carry.lanes.insert(key, Lane::new(strip));
            }
        }
        let mut moving = false;
        for (key, lane) in &mut carry.lanes {
            let gap = carry
                .over
                .filter(|slot| slot.key == *key)
                .map(|slot| slot.at);
            lane.settle(&carry.face, gap, spring);
            for place in &mut lane.tabs {
                moving |= place.step(dt);
            }
        }
        carry.lanes.retain(|key, lane| {
            Some(*key) == torn
                || carry.over.is_some_and(|slot| slot.key == *key)
                || lane.tabs.iter().any(Animated::moving)
        });
        for (key, lane) in &carry.lanes {
            let Some(header) = d.header(&zones, *key, t) else {
                continue;
            };
            let rect = lane.strip.rect(header, t);
            let end = lane.end(&d.id);
            let shown = (end - lane.offset).max(lane.strip.drawn).min(rect.w);
            let active = d.original.docks[key.0].groups[key.1].active();
            let mut strip = positioned(Rect { w: shown, ..rect })
                .bg(rgb(lane.strip.ground))
                .overflow_hidden();
            let mut row = div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .overflow_fade(fade_sides(
                    lane.offset.clamp(0., TAB_EDGE_FADE),
                    (end - lane.offset - rect.w).clamp(0., TAB_EDGE_FADE),
                ));
            for (face, place) in lane.strip.tabs.iter().zip(&lane.tabs) {
                if face.id == d.id {
                    continue;
                }
                let [x, width] = place.value;
                row = row.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(x - lane.offset))
                        .w(px(width))
                        .h(px(m.control))
                        .rounded(px(radius))
                        .when(face.id == active, |d| {
                            d.bg(tint(tab::ink(t.scheme), tab::FILL))
                        })
                        .child(face.inside(width, 0., t, w)),
                );
            }
            strip = strip.child(row);
            overlay = overlay.child(strip);
        }

        // Where a panel let go outside every strip would land.
        let line = d.line;
        let landing = d.preview.filter(|_| carry.over.is_none()).map(|preview| {
            if line {
                preview.rect
            } else {
                slot(preview.rect)
            }
        });
        match landing.filter(|r| r.w > 0. && r.h > 0.) {
            Some(r) => {
                let to = [r.x, r.y, r.w, r.h, 1.];
                if carry.glow.value[4] < 0.05 || line {
                    // It comes up in place, and travels only from one
                    // landing to the next.
                    carry
                        .glow
                        .snap([r.x, r.y, r.w, r.h, if line { 1. } else { 0.05 }]);
                }
                if carry.glow.target != to {
                    carry.glow.animate_to(to, spring);
                }
            }
            None if carry.glow.target[4] != 0. => {
                let [x, y, w, h, _] = carry.glow.value;
                carry.glow.animate_to([x, y, w, h, 0.], spring);
            }
            None => {}
        }
        moving |= carry.glow.step(dt);
        let [x, y, width, height, shown] = carry.glow.value;
        if shown > 0.004 {
            overlay = overlay.child(
                positioned(Rect {
                    x,
                    y,
                    w: width,
                    h: height,
                })
                .id("drop-preview")
                .opacity(shown.clamp(0., 1.))
                .when(line, |d| d.rounded(px(LINE_WIDTH / 2.)).bg(rgb(c.accent)))
                .when(!line, |d| {
                    let fill = if t.scheme == Scheme::Dark {
                        tint(pm_design::color::mix(c.floating, c.accent, 0.10), 0.28)
                    } else {
                        tint(c.accent, 0.08)
                    };
                    d.rounded(px(m.panel_radius))
                        .border(px(STROKE))
                        .border_color(rgb(c.accent))
                        .bg(fill)
                }),
            );
        }

        // The tab itself: along the strip it is in, else under the pointer.
        let at = (f32::from(d.at.x), f32::from(d.at.y));
        let strip = carry.over.and_then(|slot| {
            let strip = d.strips.get(&slot.key)?;
            let rect = strip.rect(d.header(&zones, slot.key, t)?, t);
            let (x, own) = carry.along(strip, rect, at.0);
            Some(((x, rect.y), own, strip.ground))
        });
        let viewport = w.viewport_size();
        let window = (f32::from(viewport.width), f32::from(viewport.height));
        let own = strip.map_or(
            carry
                .face
                .width()
                .min((window.0 - 2. * drag::CHIP_MARGIN).max(0.)),
            |(_, own, _)| own,
        );
        if carry.width.target != [own] {
            carry.width.animate_to([own], spring);
        }
        moving |= carry.width.step(dt);
        let width = carry.width.value[0];
        let to = strip.map_or_else(
            || {
                let place = (at.0 - carry.grab.0.min(own - GRAB_END), at.1 - carry.grab.1);
                drag::chip_origin(place, (own, m.control), window)
            },
            |(to, ..)| to,
        );
        // Picked up, taken into a strip or torn from one, the tab travels
        // from where it was; otherwise it is exactly under the pointer.
        let picked_up = !std::mem::replace(&mut carry.started, true);
        if (picked_up || carry.held != strip.is_some())
            && let Some(was) = carry.at
        {
            carry.slack.snap([was.0 - to.0, was.1 - to.1]);
            carry.slack.animate_to([0.; 2], spring);
        }
        carry.held = strip.is_some();
        let lift = if strip.is_some() { 0. } else { 1. };
        if carry.lift.target != [lift] {
            carry.lift.animate_to([lift], spring);
        }
        moving |= carry.slack.step(dt);
        moving |= carry.lift.step(dt);
        let place = (to.0 + carry.slack.value[0], to.1 + carry.slack.value[1]);
        carry.at = Some(place);
        let ground = strip.map_or(c.panel, |(_, _, ground)| ground);
        let lying = pm_design::color::mix(ground, tab::ink(t.scheme), tab::FILL_LIFTED);
        // Off every strip and over no landing, letting go does nothing.
        let idle = strip.is_none() && d.preview.is_none();
        let lifted = carry.lift.value[0].clamp(0., 1.);
        let tab = positioned(Rect {
            x: place.0,
            y: place.1,
            w: width,
            h: m.control,
        })
        .id("drag-ghost")
        .rounded(px(radius))
        .bg(rgb(lying))
        .when(lifted > 0.004, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .bg(rgb(c.floating))
                    .elevated(t, Elevation::Menu)
                    .opacity(lifted),
            )
        })
        .child(
            carry
                .face
                .inside(width, 0., t, w)
                .opacity(if idle { 0.55 } else { 1. }),
        );
        if moving {
            w.request_animation_frame();
        } else {
            carry.clock.rest();
        }
        d.carry = Some(carry);
        Some(overlay.child(tab))
    }
}
