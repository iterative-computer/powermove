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

/// A hand on its way elsewhere does not part the panels it crosses: a place
/// opens once the pointer has been over it this long.
const DWELL: Duration = Duration::from_millis(70);
/// A press that changed what shows is drawn within this.
const DRAWN: Duration = Duration::from_millis(50);
/// Pictures of a stack a tab was torn from: soon, and once its tabs are still.
const AFTER: [Duration; 2] = [Duration::from_millis(20), Duration::from_millis(180)];
/// Pictures of the workspace a drag leaves: as the panel arrives, and once
/// everything is still.
const LANDING: [Duration; 2] = [Duration::from_millis(220), Duration::from_millis(140)];
const FRAME: Duration = Duration::from_millis(16);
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
    /// The strip the tab in hand is in.
    pub strip: Option<Key>,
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

/// The workspace as `layout`, whose stacks show at `shown`, while the panels
/// `moving` are in the hand: every other stack is a card, and the place of
/// one all in the hand stands open. `look` says how the stack at a key looks.
fn scene(layout: &Layout, shown: &[(Key, Rect)], moving: &[String], look: impl Fn(Key) -> Look) -> Scene {
    let mut scene = Scene::default();
    for &((dock, group), rect) in shown {
        let tabs = &layout.docks[dock].groups[group].tabs;
        match tabs.iter().find(|tab| !moving.contains(tab)) {
            Some(key) => scene.cards.push(Card { key: key.clone(), rect, look: look((dock, group)) }),
            None => scene.place = Some(rect),
        }
    }
    scene
}

impl PanelDrag {
    /// The panels in the hand.
    fn moving(&self) -> Vec<String> {
        match self.original.find(&self.id) {
            Some((d, g, _)) if self.stack => self.original.docks[d].groups[g].tabs.clone(),
            _ => vec![self.id.clone()],
        }
    }
    fn strip(&self) -> Option<Key> {
        Some(self.carry.as_ref()?.over?.key)
    }
    fn showing(&self) -> Showing {
        let strip = self.strip();
        let preview = self.preview.filter(|_| strip.is_none());
        Showing {
            target: preview.map(|p| p.target),
            near: preview.map(|p| p.near),
            strip,
        }
    }
}

impl Editor {
    fn shown(&self, layout: &Layout) -> Vec<(Key, Rect)> {
        shown_panels(
            layout,
            self.dock_bounds,
            &self.tokens,
            &self.dock_natural_heights,
            &self.absent,
            &self.dock_scroll,
        )
    }
    /// The workspace `d` shows while it does `showing`.
    fn drag_scene(&self, d: &PanelDrag, showing: Showing, cx: &gpui::App) -> Scene {
        let next = showing
            .target
            .filter(|target| !matches!(target, DropTarget::Tab { .. }))
            .and_then(|target| {
                if !d.live {
                    return self.layout.plan_floating_drop(&d.id, target, &self.panels(cx)).ok();
                }
                let preview = DropPreview { target, near: showing.near?, rect: Rect::default() };
                let mut next = d.original.clone();
                next.apply_drop(&d.id, &preview, d.stack).ok()?;
                Some(next)
            });
        let layout = next.as_ref().unwrap_or(&d.resting);
        let receives = match showing.target {
            Some(DropTarget::Tab { dock, group, .. }) => Some((dock, group)),
            _ => None,
        };
        scene(layout, &self.shown(layout), &d.moving(), |key| {
            if showing.strip == Some(key) {
                Look::Live
            } else if receives == Some(key) {
                Look::Receives
            } else {
                Look::Plain
            }
        })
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
        let Some(stage) = &mut self.stage else { return };
        stage.hold(showing.strip.is_none());
        let Some(Gesture::Panel(d)) = &mut self.gesture else { return };
        if showing == d.staged {
            d.awaiting = None;
        } else if showing.strip != d.staged.strip {
            self.stage_show(showing, cx);
        } else if d.awaiting != Some(showing) {
            d.awaiting = Some(showing);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DWELL).await;
                let _ = this.update(cx, |v, cx| {
                    if v.dragged(serial).is_some_and(|d| d.awaiting == Some(showing)) {
                        v.stage_show(showing, cx);
                    }
                });
            })
            .detach();
        }
    }
    fn stage_show(&mut self, showing: Showing, cx: &mut Context<Self>) {
        let Some(Gesture::Panel(d)) = &mut self.gesture else { return };
        d.staged = showing;
        d.awaiting = None;
        let Some(Gesture::Panel(d)) = &self.gesture else { return };
        let scene = self.drag_scene(d, showing, cx);
        if let Some(stage) = &mut self.stage {
            stage.show(scene, true);
            if showing.target.is_some() {
                crate::appkit::haptic();
            }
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
        let (mut home, mut held) = (vec![], None);
        for (key, rect) in shown {
            let group = &d.original.docks[key.0].groups[key.1];
            let viewer = group.active() == layout::VIEWER;
            if own == Some(key) {
                let press = (f32::from(d.start.x), f32::from(d.start.y));
                held = Some((Home { key: d.id.clone(), rect, viewer, tab: d.torn(&self.tokens) }, press));
            }
            if let Some(tab) = group.tabs.iter().find(|tab| !moving.contains(tab)) {
                home.push(Home { key: tab.clone(), rect, viewer, tab: None });
            }
        }
        // A tab torn from others: the one beside it shows in its place.
        let resting = own.filter(|key| home.iter().any(|h| {
            d.original.docks[key.0].groups[key.1].tabs.contains(&h.key)
        })).and_then(|(dock, group)| {
            let beside = d.original.shown_after(dock, group, &d.id, d.stack)?;
            let mut resting = d.original.clone();
            resting.set_active_tab(&beside).ok()?;
            Some(resting).filter(|_| self.layout == d.resting)
        });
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
        if let (Some(resting), Some(Gesture::Panel(d))) = (resting, &mut self.gesture) {
            d.resting = resting.clone();
            self.layout = resting;
            self.scene.update(cx, |_, cx| cx.notify());
            self.repicture(&AFTER, FADE, cx);
        }
        self.stage_show(Showing::default(), cx);
        true
    }
    /// New pictures of the workspace as it is, each after its wait; they
    /// come up over the old ones in `seconds`.
    fn repicture(&self, waits: &'static [Duration], seconds: f64, cx: &mut Context<Self>) {
        let Some(serial) = self.stage.as_ref().map(|stage| stage.serial) else { return };
        cx.spawn(async move |this, cx| {
            for wait in waits {
                cx.background_executor().timer(*wait).await;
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
        for _ in 0..12 {
            if this.update(cx, |v, _| v.drawn()).unwrap_or(true) {
                break;
            }
            cx.background_executor().timer(FRAME).await;
        }
        // Drawn, then shown: never while the next frame is on its way.
        for _ in 0..2 {
            cx.background_executor().timer(2 * FRAME).await;
            if this.update(cx, |_, _| ()).is_err() {
                return;
            }
        }
        let Ok(Some((cards, held, number))) = this.update(cx, |v, _| {
            let number = v.host.as_ref()?.borrow().window.windowNumber();
            v.staged_panels(serial).map(|(cards, held)| (cards, held, number))
        }) else {
            return;
        };
        let shot = cx.background_executor().spawn(async move { photograph(number) }).await;
        let _ = this.update(cx, |v, _| {
            if let (Some(shot), Some(stage)) = (shot, v.staged(serial)) {
                stage.picture(&shot, &cards, held, seconds);
            }
        });
    }
    fn staged(&mut self, serial: u64) -> Option<&mut Stage> {
        self.stage.as_mut().filter(|stage| stage.serial == serial)
    }
    /// Where the stage's panels stand in the window now, and the one that
    /// was in the hand once it is let go.
    fn staged_panels(&self, serial: u64) -> Option<(Vec<(String, Rect)>, Option<Rect>)> {
        let stage = self.stage.as_ref().filter(|s| s.serial == serial)?;
        let shown = self.shown(&self.layout);
        let held = stage.landing.as_ref().and_then(|landing| {
            let (dock, group, _) = self.layout.find(&landing.id)?;
            shown.iter().find(|(key, _)| *key == (dock, group))
        });
        let cards = shown
            .iter()
            .filter_map(|(key, rect)| {
                let tabs = &self.layout.docks[key.0].groups[key.1].tabs;
                Some((tabs.iter().find(|tab| stage.has(tab))?.clone(), *rect))
            })
            .collect();
        Some((cards, held.map(|(_, rect)| *rect)))
    }

    /// The workspace as it was picked up from, before a drag's end changes it.
    pub(super) fn put_back(&mut self, drag: &PanelDrag) {
        if self.layout == drag.resting {
            self.layout = drag.original.clone();
        }
    }
    /// The drag is over and the workspace is as it leaves it: the panel
    /// flies from the hand to its place there, and the stage goes.
    pub(super) fn land_panel(&mut self, drag: &PanelDrag, cx: &mut Context<Self>) {
        let Some(stage) = &mut self.stage else { return };
        let serial = stage.serial;
        stage.landing = Some(Landing {
            id: drag.id.clone(),
            moving: drag.moving(),
            strip: drag.strip().is_some(),
        });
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
                let mut moved = false;
                for wait in LANDING {
                    cx.background_executor().timer(wait).await;
                    moved = settled(&this, serial, cx);
                    Self::retake(&this, serial, FADE, cx).await;
                }
                cx.background_executor().timer(LANDED.saturating_sub(LANDING[0] + LANDING[1])).await;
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
        let last = scene(&self.layout, &shown, &landing.moving, |key| {
            if landing.strip && own == Some(key) { Look::Live } else { Look::Plain }
        });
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

    /// The panel in the hand leaves its place open, and every other panel
    /// shows once, wherever the hand is about to put it.
    #[test]
    fn the_place_a_panel_would_take_stands_open() {
        let before = Layout::preset("edit");
        let id = "inspector".to_owned();
        let moving = [id.clone()];
        let at_home = scene(&before, &shown(&before), &moving, |_| Look::Plain);
        let (d, g, _) = before.find(&id).unwrap();
        let home = shown(&before).into_iter().find(|(key, _)| *key == (d, g)).unwrap().1;
        assert_eq!(at_home.place, Some(home));
        let targets = [
            DropTarget::Split { dock: 0, group: 0 },
            DropTarget::Split { dock: 0, group: 1 },
            DropTarget::Split { dock: 2, group: 0 },
            DropTarget::Beside { dock: 0, after: true },
            DropTarget::Edge(layout::Edge::Top),
        ];
        for target in targets {
            let mut next = before.clone();
            next.move_panel_to(&id, target).expect("the panel may go there");
            let there = scene(&next, &shown(&next), &moving, |_| Look::Plain);
            let place = there.place.expect("a place opens");
            assert!(place.w > 0. && place.h > 0., "{target:?}: {place:?}");
            let mut keys: Vec<_> = there.cards.iter().map(|c| c.key.clone()).collect();
            let mut were: Vec<_> = at_home.cards.iter().map(|c| c.key.clone()).collect();
            keys.sort();
            were.sort();
            assert_eq!(keys, were, "{target:?}: the same panels, by the same names");
            for card in &there.cards {
                let over = card.rect.intersection(place);
                assert!(over.w <= 0.5 || over.h <= 0.5, "{target:?}: {} is in the way", card.key);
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
        let scene = scene(&layout, &shown(&layout), &moving, |_| Look::Plain);
        assert_eq!(scene.place, None);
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
