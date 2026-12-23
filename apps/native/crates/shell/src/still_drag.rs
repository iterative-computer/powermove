//! What a panel drag draws in its own window: the tab in hand and the strips
//! it is over, whose tabs make room for it. Off every strip the panel itself
//! is in the hand (`panel_stage`).
use super::tab_strip::{Strip, TabFace, fade_sides};
use super::{Editor, Gesture, PanelDrag, Shot, TAB_EDGE_FADE, TAB_SPACING, positioned, tint};
use crate::{
    drag,
    kit::Recipes as _,
    layout::{DropPreview, DropTarget, Geometry, Rect, TabTrack, stacks},
    panel_stage::{Staying, Tab, Tear},
};
use gpui::prelude::*;
use gpui::{App, Div, FontWeight, Window, div, px, rgb};
use pm_design::{
    Elevation, Tokens,
    motion::{Animated, Clock, POINT_PRECISION, Spring, UNIT_PRECISION},
    tab,
};
use std::collections::HashMap;

/// A tab in hand stays in its strip until the pointer is this far off the
/// header: a hand moving along a strip never tears a tab out by accident.
const HOLD: f32 = 12.;
/// The top of a header is the top of its panel, where a hand goes to put
/// something before it; the tabs are taken below this.
const TOP: f32 = 9.;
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
    /// The hand is on the strip and takes the tab along it; else it is over
    /// the panel, and the strip only shows where the tab would be.
    pub along: bool,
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
    /// Whether a strip has it, and whether along it or only in its place.
    held: Option<bool>,
    /// 0 lying in a strip, 1 off it.
    lift: Animated<1>,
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
            held: None,
            lift: Animated::new(
                [if at.is_some() { 0. } else { 1. }],
                Spring::SNAP,
                UNIT_PRECISION,
            ),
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
    /// The tab torn from others, as the one tab of its header.
    pub(super) fn torn(&self, t: &Tokens) -> Option<Tab> {
        let (d, g, _) = self.original.find(&self.id)?;
        let strip = self.strips.get(&(d, g)).filter(|s| self.single() && s.tabs.len() > 1)?;
        let face = strip.tabs.iter().find(|tab| tab.id == self.id)?;
        Some(Tab {
            strip: strip.rect(self.header(&self.geometry, (d, g), t)?, t),
            title: face.title.to_string(),
            width: face.width(),
            size: face.size,
            radius: t.radius.nested(t.metrics.panel_radius, (t.metrics.header - t.metrics.control) / 2.),
            ground: pm_design::color::mix(strip.ground, tab::ink(t.scheme), tab::FILL),
            ink: t.colors.text,
        })
    }
    /// The tabs the torn one leaves in its strip, on their way to closing up.
    pub(super) fn tear(&self, t: &Tokens) -> Option<Tear> {
        let (d, g, _) = self.original.find(&self.id)?;
        let strip = self.strips.get(&(d, g)).filter(|s| self.single() && s.tabs.len() > 1)?;
        let rect = strip.rect(self.header(&self.geometry, (d, g), t)?, t);
        let pictured = Lane::new(strip);
        let mut now = self
            .carry
            .as_ref()
            .and_then(|carry| carry.lanes.get(&(d, g)))
            .cloned()
            .unwrap_or_else(|| pictured.clone());
        let was: Vec<f32> = now.tabs.iter().map(|tab| tab.value[0]).collect();
        now.settle(strip.tabs.iter().find(|tab| tab.id == self.id)?, None, Spring::SNAP);
        let end = strip.tabs.iter().zip(&now.tabs).filter(|(tab, _)| tab.id != self.id);
        let end = end.map(|(_, place)| place.target[0] + place.target[1]).fold(0., f32::max);
        let offset = now.offset.min((end - rect.w).max(0.));
        let tabs = strip.tabs.iter().enumerate().filter(|(_, tab)| tab.id != self.id);
        let tabs = tabs.filter_map(|(i, _)| {
            let [x, w] = pictured.tabs[i].value;
            let whole = Rect { x: rect.x + x - strip.offset, w, ..rect };
            let shown = whole.intersection(rect);
            let cut = shown.x - whole.x;
            (shown.w > 0.).then(|| Staying {
                pictured: shown,
                from: rect.x + was[i] - now.offset + cut,
                to: rect.x + now.tabs[i].target[0] - offset + cut,
            })
        });
        Some(Tear { strip: rect, ground: strip.ground, tabs: tabs.collect() })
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
        let held = carry.over.filter(|slot| slot.along).map(|slot| slot.key);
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
            let near = if held == Some(key) {
                Rect { x: header.x - HOLD, y: header.y - HOLD, w: header.w + 2. * HOLD, h: header.h + 2. * HOLD }
            } else {
                // Its tabs, and the room one more would take.
                let end = strip.left + strip.drawn + carry.face.width() + TAB_SPACING;
                Rect { y: header.y + TOP, w: end.min(header.w), h: header.h - TOP, ..header }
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
        Some(Slot { key, at, along: true })
    }
    /// The strip the panel in hand would join from over the panel under it.
    pub(super) fn joins(&self, zones: &Geometry, aim: Option<DropPreview>, t: &Tokens) -> Option<Slot> {
        let DropTarget::Tab { dock, group, .. } = aim?.target else { return None };
        if !self.live || !self.single() || !stacks(&self.id) {
            return None;
        }
        let key = (dock, group);
        let strip = self.strips.get(&key)?;
        self.header(zones, key, t)?;
        let (d, g, home) = self.original.find(&self.id)?;
        // Over the stack it came from it goes back to its place.
        let at = if key == (d, g) { home } else { strip.others(&self.id).count() };
        Some(Slot { key, at, along: false })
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
        let Some(slot) = self.carry.as_ref().and_then(|c| c.over).filter(|slot| slot.along) else {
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
        Carry::new(face, (tab::PAD, t.metrics.control / 2.), None)
    }

    pub(super) fn drag_overlay(&mut self, w: &mut Window, cx: &App) -> Option<Div> {
        let fresh = match &self.gesture {
            // A panel dragged in from a window of its own is there to see.
            Some(Gesture::Panel(d)) if d.moved && d.live => {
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
        let staged = self.stage.is_some();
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
            // The tab that joins a stack is the one it shows.
            let joined = carry.over.is_some_and(|slot| slot.key == *key);
            let active = (!joined).then(|| d.base.docks[key.0].groups[key.1].active());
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
                        .when(active == Some(face.id.as_str()), |d| {
                            d.bg(tint(tab::ink(t.scheme), tab::FILL))
                        })
                        .child(face.inside(width, 0., t, w)),
                );
            }
            strip = strip.child(row);
            overlay = overlay.child(strip);
        }

        // The tab itself: along the strip it is in, else under the pointer.
        let at = (f32::from(d.at.x), f32::from(d.at.y));
        let strip = carry.over.and_then(|slot| {
            let strip = d.strips.get(&slot.key)?;
            let rect = strip.rect(d.header(&zones, slot.key, t)?, t);
            let (x, own) = if slot.along {
                carry.along(strip, rect, at.0)
            } else {
                let (others, own) = strip.with(&carry.face);
                let before = length(&others[..slot.at.min(others.len())]);
                let gap = if slot.at > 0 { TAB_SPACING } else { 0. };
                let offset = carry.lanes.get(&slot.key).map_or(strip.offset, |lane| lane.offset);
                (rect.x + (before + gap - offset).clamp(0., (rect.w - own).max(0.)), own)
            };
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
        let held = carry.over.filter(|_| strip.is_some()).map(|slot| slot.along);
        let shown = carry.held.is_some() || held != Some(false);
        if (picked_up || carry.held != held)
            // One a strip only shows the place of is not in the hand.
            && let Some(was) = carry.at.filter(|_| shown)
        {
            carry.slack.snap([was.0 - to.0, was.1 - to.1]);
            carry.slack.animate_to([0.; 2], spring);
        }
        carry.held = held;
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
        // The stage shows the panel itself, from the moment it is ready.
        let own = d.live && torn.is_none() && matches!(d.shot, Shot::Asked);
        let hidden = strip.is_none() && (staged || own);
        d.carry = Some(carry);
        // Under the stage the workspace stands as a release would leave it:
        // the strips drawn here are not where these tabs are in it.
        if d.resting != d.base {
            return Some(div());
        }
        Some(overlay.when(!hidden, |overlay| overlay.child(tab)))
    }
}
