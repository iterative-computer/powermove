//! A panel drag off every tab strip: what the stage (`panel_stage`) shows of
//! it, from the panel leaving the workspace until it has landed.
use super::{Editor, Gesture, PanelDrag};
use crate::{
    drag,
    layout::{self, DropPreview, DropTarget, Layout, Near, Rect},
    panel_stage::{Card, FADE, Home, LANDED, Landing, Look, Scene, Stage},
    window_capture::{self, Picture},
};
use gpui::{AsyncApp, Context, WeakEntity};
use pm_design::Tokens;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    time::{Duration, Instant},
};

use super::still_drag::Key;

/// A hand on its way elsewhere opens no place in the panels it crosses: one
/// this fast, in points a second, has to slow down first. One that stops dead
/// says so by silence, so it is looked at again this often.
const PASSING: f32 = 400.;
const AGAIN: Duration = Duration::from_millis(30);
/// A press that changed what shows is drawn within this.
const DRAWN: Duration = Duration::from_millis(50);
/// Pictures of a workspace laid out anew under the stage: as soon as it is
/// drawn, and once everything in it is still.
const LAID: [Duration; 2] = [Duration::ZERO, Duration::from_millis(180)];
const FRAME: Duration = Duration::from_millis(16);
/// Frames until a workspace that is drawn is on screen, and the most to wait
/// for it.
const SHOWN: usize = 2;
const WAITED: usize = 20;
/// The hand's speed is read over about this many seconds, and is nothing
/// once it has rested for `REST`.
const PACE: f32 = 0.04;
const REST: f32 = 0.08;
/// The most of it a panel let go keeps, in points a second.
const THROW: f32 = 2400.;

pub(super) fn serial() -> u64 {
    thread_local!(static NEXT: Cell<u64> = const { Cell::new(1) });
    NEXT.replace(NEXT.get() + 1)
}

/// The picture of the window a drag begins with.
#[derive(Clone, Default)]
pub(super) enum Shot {
    #[default]
    Unasked,
    Asked,
    /// None when the window could not be read: its panels show as plain
    /// surfaces.
    Taken(Option<Rc<Picture>>),
}

/// How fast the hand moves.
#[derive(Clone, Copy, Default)]
pub(super) struct Pace {
    last: Option<(Instant, (f32, f32))>,
    speed: (f32, f32),
}
impl Pace {
    pub(super) fn at(&mut self, at: (f32, f32)) {
        let now = drag::now();
        if let Some((then, was)) = self.last {
            let dt = now.duration_since(then).as_secs_f32();
            if dt < 0.001 {
                return;
            }
            let k = (dt / PACE).min(1.);
            let mix = |v: f32, from: f32, to: f32| v + ((to - from) / dt - v) * k;
            self.speed = (mix(self.speed.0, was.0, at.0), mix(self.speed.1, was.1, at.1));
        }
        self.last = Some((now, at));
    }
    fn passing(&self) -> bool {
        let (x, y) = self.speed();
        x.hypot(y) > PASSING
    }
    fn speed(&self) -> (f32, f32) {
        match self.last {
            Some((then, _)) if drag::now().duration_since(then).as_secs_f32() < REST => (
                self.speed.0.clamp(-THROW, THROW),
                self.speed.1.clamp(-THROW, THROW),
            ),
            _ => (0., 0.),
        }
    }
}

/// What the stage shows a drag doing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Showing {
    /// Where it would land, off every strip.
    pub target: Option<DropTarget>,
    /// What it would land against there.
    near: Option<Near>,
    /// The strip the tab in hand is taken along.
    pub strip: Option<Key>,
    /// The stack it would join: its strip makes room for the tab.
    joins: Option<Key>,
}
impl Showing {
    /// The panel stack that makes room for it.
    fn panel(&self) -> Option<Key> {
        self.joins.or(match self.near? {
            Near::Tab(dock, group) | Near::Above(dock, group) | Near::Below(dock, group)
            | Near::Side(dock, group, _) => {
                Some((dock, group))
            }
            _ => None,
        })
    }
}

/// Each panel stack of `layout` and what shows of it, in window points: its
/// side column scrolled as it is now and cut to the column's viewport.
pub(super) fn shown_panels(
    layout: &Layout,
    bounds: Rect,
    t: &Tokens,
    heights: &BTreeMap<String, f32>,
    absent: &BTreeSet<String>,
    scroll: &HashMap<String, f32>,
) -> Vec<(Key, Rect)> {
    let g = layout.visible_geometry(bounds, t, heights, absent, None);
    let offset = |dock: usize, column: &Rect| {
        let foot = g.panels.iter().filter(|p| p.dock == dock).map(|p| p.rect.y + p.rect.h);
        let most = (foot.fold(column.y, f32::max) - column.y - column.h).max(0.);
        scroll.get(&layout.docks[dock].id).map_or(0., |by| by.clamp(0., most))
    };
    g.panels
        .iter()
        .map(|p| {
            let shown = g.side_docks.get(&p.dock).map_or(p.rect, |column| {
                Rect { y: p.rect.y - offset(p.dock, column), ..p.rect }.intersection(*column)
            });
            ((p.dock, p.group), shown)
        })
        .collect()
}

/// The stacks of `layout`, which show at `shown`, while the panels `moving`
/// are in the hand. Only what `place` opens in steps aside for it, `gap`
/// clear of it; every other panel stays where it is.
fn scene(
    layout: &Layout,
    shown: &[(Key, Rect)],
    moving: &[String],
    place: Option<Place>,
    gap: f32,
    look: impl Fn(Key) -> Look,
) -> Scene {
    let mut scene = Scene { place: place.map(|p| p.rect), ..Scene::default() };
    let aside = place.filter(|p| p.parts).map(|p| p.rect);
    for &((dock, group), rect) in shown {
        let tabs = &layout.docks[dock].groups[group].tabs;
        if let Some(key) = tabs.iter().find(|tab| !moving.contains(tab)) {
            if place.is_some_and(|p| {
                let at = p.rect.intersection(rect);
                at.w > p.rect.w * 0.9 && at.h > p.rect.h * 0.9
            }) {
                scene.over = Some(key.clone());
            }
            let rect = aside.map_or(rect, |place| rect.beside(place, gap));
            scene.cards.push(Card { key: key.clone(), rect, look: look((dock, group)) });
        }
    }
    scene
}
/// The place the panel in the hand would take.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    rect: Rect,
    /// The panels it opens in step aside; else it is over one they join.
    parts: bool,
}

impl PanelDrag {
    /// The panels in the hand.
    fn moving(&self) -> Vec<String> {
        match self.original.find(&self.id) {
            Some((d, g, _)) if self.stack => self.original.docks[d].groups[g].tabs.clone(),
            _ => vec![self.id.clone()],
        }
    }
    /// Each column's scroll: as at pick-up, but for the drag's own.
    pub(super) fn scrolls(&self) -> HashMap<String, f32> {
        let mut scrolls = self.scroll.clone();
        for (id, by) in &self.scrolled {
            *scrolls.entry(id.clone()).or_default() += by;
        }
        scrolls
    }
    fn showing(&self) -> Showing {
        let over = self.carry.as_ref().and_then(|carry| carry.over);
        let preview = self.preview.filter(|_| over.is_none());
        Showing {
            target: preview.map(|p| p.target),
            near: preview.map(|p| p.near),
            strip: over.filter(|slot| slot.along).map(|slot| slot.key),
            joins: over.map(|slot| slot.key),
        }
    }
}

impl Editor {
    fn shown(&self, layout: &Layout) -> Vec<(Key, Rect)> {
        self.shown_at(layout, &self.dock_scroll)
    }
    fn shown_at(&self, layout: &Layout, scroll: &HashMap<String, f32>) -> Vec<(Key, Rect)> {
        shown_panels(
            layout,
            self.dock_bounds,
            &self.tokens,
            &self.dock_natural_heights,
            &self.absent,
            scroll,
        )
    }
    /// The workspace `d` would leave if it were let go doing `showing`; with
    /// nowhere to land, the one it was lifted from.
    fn laid(&self, d: &PanelDrag, showing: Showing) -> Layout {
        let there = || {
            let preview = DropPreview { target: showing.target?, near: showing.near?, rect: Rect::default() };
            let mut next = d.original.clone();
            next.drop_in(&d.id, &preview, d.stack, &d.geometry, &self.tokens).ok()?;
            Some(next)
        };
        there().unwrap_or_else(|| d.base.clone())
    }
    /// The place `d` would take doing `showing`, among the panels `shown`:
    /// where the hand is, whatever else a release changes.
    fn place(&self, d: &PanelDrag, showing: Showing, shown: &[(Key, Rect)], cx: &gpui::App) -> Option<Place> {
        let at = |key: Key| shown.iter().find(|(k, _)| *k == key).map(|(_, rect)| *rect);
        let body = |key: Key| {
            let r = at(key)?;
            let header = self.tokens.metrics.header.min(r.h);
            Some(Place { rect: Rect { y: r.y + header, h: r.h - header, ..r }, parts: false })
        };
        if let Some(key) = showing.joins {
            return body(key);
        }
        let Some(target) = showing.target else {
            // Let go here it goes back.
            let (dock, group, _) = d.original.find(&d.id).filter(|_| d.live)?;
            let whole = d.original.docks[dock].groups[group].tabs.iter().all(|tab| d.moving().contains(tab));
            return at((dock, group)).filter(|_| whole).map(|rect| Place { rect, parts: false });
        };
        if let DropTarget::Tab { dock, group, .. } = target {
            return body((dock, group));
        }
        if let Some(near @ (Near::Above(dock, group) | Near::Below(dock, group))) = showing.near {
            let across = d.base.horizontal_docks.contains(&d.base.docks.get(dock)?.id);
            let half = at((dock, group))?.half(near == Near::Below(dock, group), across, self.tokens.metrics.dock_gap);
            return Some(Place { rect: half, parts: true });
        }
        // Beside it in its row: the half of it on that side.
        if let Some(Near::Side(dock, group, right)) = showing.near {
            let half = at((dock, group))?.half(right, true, self.tokens.metrics.dock_gap);
            return Some(Place { rect: half, parts: true });
        }
        // A dock of its own at an edge.
        let next = if d.live {
            self.laid(d, showing)
        } else {
            self.layout.plan_floating_drop(&d.id, target, &self.panels(cx)).ok()?
        };
        let (dock, group, _) = next.find(&d.id)?;
        let rect = self.shown(&next).into_iter().find(|(key, _)| *key == (dock, group))?.1;
        Some(Place { rect, parts: true })
    }
    /// The workspace `d` shows while it does `showing`.
    fn drag_scene(&self, d: &PanelDrag, showing: Showing, cx: &gpui::App) -> Scene {
        let shown = self.shown_at(&d.base, &d.scrolls());
        let ready = self.stage.as_ref().is_none_or(|stage| stage.ready);
        let place = self.place(d, showing, &shown, cx);
        scene(&d.base, &shown, &d.moving(), place, self.tokens.metrics.dock_gap, |key| {
            if showing.joins == Some(key) && ready { Look::Live } else { Look::Plain }
        })
    }
    /// Lays the workspace out under the stage as `next`. The panels shown
    /// over it take their new pictures on their way there, and a release
    /// finds everything where it will be.
    fn lay(&mut self, next: Layout, cx: &mut Context<Self>) {
        let (Some(Gesture::Panel(d)), Some(stage)) = (&mut self.gesture, &mut self.stage) else {
            return;
        };
        if self.layout != d.resting || next == d.resting {
            return;
        }
        d.resting = next.clone();
        self.layout = next;
        self.dock_scroll = d.scrolls();
        stage.laid += 1;
        stage.ready = false;
        stage.forget_arrival();
        self.scene.update(cx, |_, cx| cx.notify());
        cx.notify();
        self.repicture(&LAID, FADE, cx);
    }
    fn dragged(&self, serial: u64) -> Option<&PanelDrag> {
        match &self.gesture {
            Some(Gesture::Panel(d)) if d.serial == serial => Some(d),
            _ => None,
        }
    }

    /// Takes the stage along with the drag: asks for the picture it opens
    /// with, opens it once the panel is off its strip, and keeps the panel
    /// under the pointer and the others out of its way.
    pub(super) fn stage_drag(&mut self, cx: &mut Context<Self>) {
        let (Some(Gesture::Panel(d)), Some(host)) = (&mut self.gesture, &self.host) else {
            return;
        };
        let serial = d.serial;
        if self.stage.as_ref().is_some_and(|stage| stage.serial != serial) {
            // The last drag's panel is still landing: it is where it belongs.
            self.stage = None;
        }
        if matches!(d.shot, Shot::Unasked) {
            d.shot = Shot::Asked;
            let number = host.borrow().window.windowNumber();
            let wait = (d.activated || d.original_maximized.is_some()).then_some(DRAWN);
            cx.spawn(async move |this, cx| {
                if let Some(wait) = wait {
                    cx.background_executor().timer(wait).await;
                }
                let shot = cx.background_executor().spawn(async move { photograph(number) }).await;
                let _ = this.update(cx, |v, cx| {
                    if let Some(Gesture::Panel(d)) = &mut v.gesture
                        && d.serial == serial
                    {
                        d.shot = Shot::Taken(shot.map(Rc::new));
                        v.stage_drag(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        if d.moved && d.live {
            // The stage's window coming and going would show the arrow.
            objc2_app_kit::NSCursor::closedHandCursor().set();
        }
        let showing = d.showing();
        let home = d.original.find(&d.id).map(|(dock, group, _)| (dock, group));
        if self.stage.is_none() {
            let ready = d.moved
                // Along its own strip a tab only changes places.
                && (showing.strip.is_none() || showing.strip != home)
                // A panel still outside changes nothing until it may dock.
                && (d.live || showing.target.is_some());
            let Shot::Taken(picture) = &d.shot else { return };
            let picture = picture.clone();
            if !ready || !self.open_stage(picture, cx) {
                return;
            }
        }
        self.stage_hold();
        let Some(Gesture::Panel(d)) = &mut self.gesture else { return };
        if showing == d.staged {
            d.awaiting = None;
        } else if showing.strip != d.staged.strip {
            self.stage_show(showing, cx);
        } else if !d.pace.passing() {
            self.stage_show(showing, cx);
        } else if d.awaiting != Some(showing) {
            // The panel it has left closes at once.
            if d.staged.panel() != showing.panel() && d.staged != Showing::default() {
                self.stage_show(Showing::default(), cx);
            }
            let Some(Gesture::Panel(d)) = &mut self.gesture else { return };
            d.awaiting = Some(showing);
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AGAIN).await;
                    let waits = this.update(cx, |v, cx| {
                        let Some(d) = v.dragged(serial).filter(|d| d.awaiting == Some(showing)) else {
                            return false;
                        };
                        let passing = d.pace.passing();
                        if !passing {
                            v.stage_show(showing, cx);
                        }
                        passing
                    });
                    if !waits.unwrap_or(false) {
                        return;
                    }
                }
            })
            .detach();
        }
    }
    /// The panel shows in the hand until a strip shows it as a tab.
    fn stage_hold(&mut self) {
        let Some(Gesture::Panel(d)) = &self.gesture else { return };
        let strip = d.showing().strip.is_some();
        if let Some(stage) = &mut self.stage {
            stage.hold(!(strip && stage.ready));
        }
    }
    fn stage_show(&mut self, showing: Showing, cx: &mut Context<Self>) {
        let Some(Gesture::Panel(d)) = &mut self.gesture else { return };
        d.staged = showing;
        d.awaiting = None;
        let Some(Gesture::Panel(d)) = &self.gesture else { return };
        if d.live {
            // A stack a tab was torn from has to be pictured first.
            let based = self.stage.as_ref().is_some_and(|stage| stage.based);
            let next = if based { self.laid(d, showing) } else { d.base.clone() };
            self.lay(next, cx);
        }
        self.restage(cx);
        self.stage_hold();
        if self.stage.is_some() && (showing.target.is_some() || showing.joins.is_some()) {
            crate::appkit::haptic();
        }
    }
    /// The stage as the drag stands now: panels may have asked for other
    /// heights, and a strip shows through once it is drawn.
    fn restage(&mut self, cx: &mut Context<Self>) {
        let Some(Gesture::Panel(d)) = &self.gesture else { return };
        let scene = self.drag_scene(d, d.staged, cx);
        if let Some(stage) = self.stage.as_mut().filter(|stage| stage.scene != scene) {
            stage.show(scene, true);
        }
    }
    /// The column under the drag scrolled: its panels move with it, and
    /// another may have come under the hand.
    pub(super) fn stage_scrolled(&mut self, cx: &mut Context<Self>) {
        self.stage_drag(cx);
        let Some(Gesture::Panel(d)) = &self.gesture else { return };
        let scene = self.drag_scene(d, d.staged, cx);
        let Some(stage) = &mut self.stage else { return };
        stage.show(scene, false);
        if !std::mem::replace(&mut stage.refreshing, true) {
            self.repicture(&[Duration::ZERO, FRAME], 0., cx);
        }
    }
    fn open_stage(&mut self, picture: Option<Rc<Picture>>, cx: &mut Context<Self>) -> bool {
        let (Some(Gesture::Panel(d)), Some(host)) = (&self.gesture, &self.host) else {
            return false;
        };
        let own = d.original.find(&d.id).filter(|_| d.live).map(|(dock, group, _)| (dock, group));
        let shown = self.shown(&d.original);
        let moving = d.moving();
        // A tab torn from others: the one beside it shows in its place.
        let beside = own.and_then(|(dock, group)| d.original.shown_after(dock, group, &d.id, d.stack));
        let base = beside.filter(|id| !moving.contains(id) && self.layout == d.original).and_then(|beside| {
            let mut base = d.original.clone();
            base.set_active_tab(&beside).ok()?;
            Some(base)
        });
        let (mut home, mut held) = (vec![], None);
        for (key, rect) in shown {
            let group = &d.original.docks[key.0].groups[key.1];
            let viewer = group.active() == layout::VIEWER;
            if own == Some(key) {
                let press = (f32::from(d.start.x), f32::from(d.start.y));
                held = Some((Home { key: d.id.clone(), rect, viewer, tab: d.torn(&self.tokens), tear: None }, press));
            }
            let (viewer, tear) = match &base {
                Some(base) if own == Some(key) => {
                    let viewer = base.docks[key.0].groups[key.1].active() == layout::VIEWER;
                    (viewer, d.tear(&self.tokens))
                }
                _ => (viewer, None),
            };
            if let Some(tab) = group.tabs.iter().find(|tab| !moving.contains(tab)) {
                home.push(Home { key: tab.clone(), rect, viewer, tab: None, tear });
            }
        }
        let window = host.borrow().window.clone();
        let Some(mut stage) = Stage::new(
            &window,
            picture.as_deref(),
            &self.tokens,
            self.dock_bounds,
            home,
            held,
        ) else {
            return false;
        };
        stage.serial = d.serial;
        stage.lift((f32::from(d.at.x), f32::from(d.at.y)));
        self.stage = Some(stage);
        if let (Some(base), Some(Gesture::Panel(d))) = (base, &mut self.gesture) {
            d.base = base;
            if let Some(stage) = &mut self.stage {
                stage.based = false;
            }
        }
        self.stage_show(Showing::default(), cx);
        true
    }
    /// New pictures of the workspace as it is, each after its wait; they
    /// come up over the old ones in `seconds`.
    fn repicture(&self, waits: &'static [Duration], seconds: f64, cx: &mut Context<Self>) {
        let Some((serial, laid)) = self.stage.as_ref().map(|s| (s.serial, s.laid)) else { return };
        cx.spawn(async move |this, cx| {
            for wait in waits {
                cx.background_executor().timer(*wait).await;
                if !this.update(cx, |v, _| v.staged(serial).is_some_and(|s| s.laid == laid)).unwrap_or(false) {
                    return;
                }
                Self::retake(&this, serial, seconds, cx).await;
            }
            let _ = this.update(cx, |v, _| {
                if let Some(stage) = &mut v.stage {
                    stage.refreshing = false;
                }
            });
        })
        .detach();
    }
    /// Whether the window has drawn the workspace as it is.
    fn drawn(&self) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let shown = self.shown(&self.layout);
        shown.len() == self.geometry.panels.len()
            && shown.iter().zip(&self.geometry.panels).all(|((key, rect), p)| {
                let column = self.geometry.side_docks.get(&p.dock);
                let r = column.map_or(p.rect, |column| p.rect.intersection(*column));
                *key == (p.dock, p.group)
                    && near(r.x, rect.x)
                    && near(r.y, rect.y)
                    && near(r.w, rect.w)
                    && near(r.h, rect.h)
            })
    }
    async fn retake(this: &WeakEntity<Self>, serial: u64, seconds: f64, cx: &mut AsyncApp) {
        let Ok(Some(laid)) = this.update(cx, |v, _| v.staged(serial).map(|stage| stage.laid)) else {
            return;
        };
        let mut drawn = 0;
        for _ in 0..WAITED {
            let now = this.update(cx, |v, _| {
                let same = v.staged(serial).is_some_and(|stage| stage.laid == laid);
                same.then(|| v.drawn())
            });
            let Ok(Some(now)) = now else { return };
            drawn = if now { drawn + 1 } else { 0 };
            if drawn > SHOWN {
                break;
            }
            cx.background_executor().timer(FRAME).await;
        }
        if drawn <= SHOWN {
            return;
        }
        let Ok(Some((cards, held, number))) = this.update(cx, |v, cx| {
            let number = v.host.as_ref()?.borrow().window.windowNumber();
            let stage = v.staged(serial)?;
            if stage.landing.is_none() {
                stage.ready = true;
                v.restage(cx);
                v.stage_hold();
            }
            v.staged_panels(serial).map(|(cards, held)| (cards, held, number))
        }) else {
            return;
        };
        let shot = cx.background_executor().spawn(async move { photograph(number) }).await;
        let _ = this.update(cx, |v, cx| {
            // Not one of a workspace laid out anew since.
            if let (Some(shot), Some(stage)) = (shot, v.staged(serial).filter(|s| s.laid == laid)) {
                stage.picture(&Rc::new(shot), cards, held, seconds);
                if !std::mem::replace(&mut stage.based, true)
                    && let Some(showing) = v.dragged(serial).map(|d| d.staged)
                {
                    v.stage_show(showing, cx);
                }
            }
        });
    }
    fn staged(&mut self, serial: u64) -> Option<&mut Stage> {
        self.stage.as_mut().filter(|stage| stage.serial == serial)
    }
    /// Where the stage's panels stand in the window now, and the one that is
    /// or was in the hand, if it shows there.
    fn staged_panels(&self, serial: u64) -> Option<(Vec<(String, Rect)>, Option<Rect>)> {
        let stage = self.stage.as_ref().filter(|s| s.serial == serial)?;
        let shown = self.shown(&self.layout);
        let group = |key: Key| &self.layout.docks[key.0].groups[key.1];
        let moving = match (&stage.landing, self.dragged(serial)) {
            (Some(landing), _) => landing.moving.clone(),
            (None, Some(d)) => d.moving(),
            _ => vec![],
        };
        let own = |key: Key| moving.iter().any(|id| group(key).active() == id);
        let held = shown.iter().find(|(key, _)| own(*key)).map(|(_, rect)| *rect);
        let cards = shown
            .iter()
            // It would join these tabs, and they still show their own.
            .filter(|(key, _)| stage.landing.is_some() || !own(*key))
            .filter_map(|(key, rect)| Some((group(*key).tabs.iter().find(|tab| stage.has(tab))?.clone(), *rect)))
            .collect();
        Some((cards, held))
    }

    /// The workspace as it was picked up from, before a drag's end changes it.
    pub(super) fn put_back(&mut self, drag: &PanelDrag) {
        if self.layout == drag.resting && drag.resting != drag.original {
            self.layout = drag.original.clone();
            self.dock_scroll = drag.scrolls();
        }
    }
    /// The drag is over and the workspace is as it leaves it: the panel
    /// flies from the hand to its place there, and the stage goes.
    pub(super) fn land_panel(&mut self, drag: &PanelDrag, cx: &mut Context<Self>) {
        let Some(stage) = &mut self.stage else { return };
        let serial = stage.serial;
        let foreseen = self.layout == drag.resting;
        let showing = drag.showing();
        stage.laid += 1;
        stage.landing = Some(Landing {
            id: drag.id.clone(),
            moving: drag.moving(),
            strip: showing.strip.is_some(),
            joins: showing.joins.is_some(),
        });
        stage.arrive(foreseen);
        let moved = self.settle_stage(serial, drag.pace.speed());
        // A panel from a window of its own does not fly: once the others
        // stand where it left them, it shows as soon as it is drawn.
        let mut still = !drag.live && !moved;
        cx.spawn(async move |this, cx| {
            // A panel may ask for another height once it stands in its new
            // place: the stage waits for the workspace to be still.
            if still {
                cx.background_executor().timer(DRAWN).await;
                still = !settled(&this, serial, cx);
                Self::retake(&this, serial, FADE, cx).await;
            }
            for _ in 0..if still { 0 } else { 4 } {
                let (start, mut moved) = (Instant::now(), false);
                for wait in LAID {
                    cx.background_executor().timer(wait).await;
                    moved = settled(&this, serial, cx);
                    Self::retake(&this, serial, FADE, cx).await;
                }
                cx.background_executor().timer(LANDED.saturating_sub(start.elapsed())).await;
                if !moved && !settled(&this, serial, cx) {
                    break;
                }
            }
            let _ = this.update(cx, |v, _| {
                if let Some(stage) = v.staged(serial) {
                    stage.leave();
                }
            });
            cx.background_executor().timer(Duration::from_secs_f64(FADE)).await;
            let _ = this.update(cx, |v, _| {
                if v.staged(serial).is_some() {
                    v.stage = None;
                }
            });
        })
        .detach();
        cx.notify();
    }
    /// Sends everything on the stage of a drag let go to where it stands in
    /// the workspace now; whether that is not where it was going.
    fn settle_stage(&mut self, serial: u64, speed: (f32, f32)) -> bool {
        let Some(landing) = self.staged(serial).and_then(|stage| stage.landing.take()) else {
            return false;
        };
        let shown = self.shown(&self.layout);
        let own = self.layout.find(&landing.id).map(|(dock, group, _)| (dock, group));
        // Its strip has shown it since before it was let go; the panel itself
        // is on its way.
        let joined = shown.iter().find(|(key, _)| own == Some(*key) && landing.joins && !landing.strip);
        let header = self.tokens.metrics.header;
        let place = joined.map(|(_, r)| Place {
            rect: Rect { y: r.y + header.min(r.h), h: (r.h - header).max(0.), ..*r },
            parts: false,
        });
        let mut last = scene(&self.layout, &shown, &landing.moving, place, 0., |key| {
            if landing.joins && own == Some(key) { Look::Live } else { Look::Plain }
        });
        last.taken = place.is_some();
        let to = shown.iter().find(|(key, _)| own == Some(*key) && !landing.strip);
        let Some(stage) = &mut self.stage else { return false };
        stage.landing = Some(landing);
        let moved = stage.scene != last;
        if moved {
            stage.show(last, true);
        }
        if let Some((_, to)) = to {
            stage.land(*to, speed);
        }
        moved
    }
}

fn settled(this: &WeakEntity<Editor>, serial: u64, cx: &mut AsyncApp) -> bool {
    this.update(cx, |v, _| v.settle_stage(serial, (0., 0.))).unwrap_or(false)
}
/// The editor window as it is on screen.
fn photograph(number: isize) -> Option<Picture> {
    window_capture::picture(u32::try_from(number).ok()?, None, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_design::Scheme;

    const BOUNDS: Rect = Rect { x: 0., y: 52., w: 1366., h: 800. };

    fn shown(layout: &Layout) -> Vec<(Key, Rect)> {
        let t = Tokens::new(Scheme::Dark, Default::default());
        shown_panels(layout, BOUNDS, &t, &BTreeMap::new(), &BTreeSet::new(), &HashMap::new())
    }
    fn tabs(layout: &Layout) -> usize {
        layout.docks.iter().flat_map(|d| &d.groups).count()
    }

    /// Only the panel under the hand makes room, and the place it makes is
    /// under the hand: nothing else moves until the panel is let go.
    #[test]
    fn a_place_opens_in_the_panel_it_is_aimed_at_and_nowhere_else() {
        let layout = Layout::preset("edit");
        let moving = ["inspector".to_owned()];
        let shown = shown(&layout);
        let still = scene(&layout, &shown, &moving, None, 8., |_| Look::Plain);
        assert!(still.cards.iter().all(|c| shown.iter().any(|(_, rect)| *rect == c.rect)));
        for (aimed, rect) in &shown {
            for below in [false, true] {
                let place = Place { rect: rect.half(below, false, 8.), parts: true };
                let there = scene(&layout, &shown, &moving, Some(place), 8., |_| Look::Plain);
                assert_eq!(there.cards.len(), still.cards.len());
                for (card, was) in there.cards.iter().zip(&still.cards) {
                    if was.rect == *rect {
                        assert_eq!(card.rect, rect.half(!below, false, 8.), "{aimed:?}: the other half");
                    } else {
                        assert_eq!(card, was, "{aimed:?} is not its neighbour's business");
                    }
                }
            }
        }
    }
    /// A tab torn from others leaves their panel where it is, under the name
    /// of one that stays.
    #[test]
    fn a_torn_tab_leaves_its_stack_standing() {
        let mut layout = Layout::preset("edit");
        layout.docks[0].groups[0].tabs.push("transcript".into());
        let group = layout
            .docks
            .iter()
            .flat_map(|d| &d.groups)
            .find(|g| g.tabs.len() > 1)
            .expect("the preset has a stack");
        let moving = [group.tabs[0].clone()];
        let scene = scene(&layout, &shown(&layout), &moving, None, 8., |_| Look::Plain);
        assert_eq!(scene.cards.len(), tabs(&layout));
        assert!(scene.cards.iter().any(|c| c.key == group.tabs[1]));
        assert!(scene.cards.iter().all(|c| c.key != moving[0]));
    }
    /// A panel thrown lands with the hand's speed; one let go after a rest
    /// does not move on.
    #[test]
    fn a_rested_hand_throws_nothing() {
        let start = Instant::now();
        drag::set_frame_time(Some(start));
        let mut pace = Pace::default();
        for i in 0..12 {
            pace.at((10. * i as f32, 0.));
            drag::advance_frame_time(0.01);
        }
        let (x, y) = pace.speed();
        assert!((900. ..=1000.5).contains(&x) && y == 0., "{x}");
        drag::advance_frame_time(0.2);
        assert_eq!(pace.speed(), (0., 0.));
        drag::set_frame_time(None);
    }
}
