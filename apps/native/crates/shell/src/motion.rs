//! GPUI side of the motion system (`pm_design::motion`): hover washes and a
//! gliding selection. Owners call [`Motion::frame`] once per render; it steps
//! every value and requests the next frame only while something still moves.
use gpui::{Bounds, Pixels, Window, px};
use pm_design::{
    Tokens,
    motion::{Animated, Clock, POINT_PRECISION, Preset, Spring},
};
use std::{cell::RefCell, collections::HashMap, hash::Hash, rc::Rc, time::Instant};

/// Hover washes keyed by control. The control under the pointer washes in
/// quickly; the one it left for a neighbour vanishes in ~80 ms; a wash left
/// for nothing fades out slowly. Interrupting either keeps its velocity.
pub struct Hovers<K> {
    washes: HashMap<K, Animated<1>>,
    current: Option<K>,
}
impl<K> Default for Hovers<K> {
    fn default() -> Self {
        Self {
            washes: HashMap::new(),
            current: None,
        }
    }
}
impl<K: Copy + Eq + Hash> Hovers<K> {
    /// The pointer entered (`true`) or left `key`.
    pub fn hover(&mut self, key: K, hovered: bool, t: &Tokens) {
        self.hover_on(key, hovered, [Preset::HoverIn, Preset::HoverOut], t);
    }
    /// [`Self::hover`] on springs of its own: arriving, then leaving.
    pub fn hover_on(&mut self, key: K, hovered: bool, [arrive, leave]: [Preset; 2], t: &Tokens) {
        if hovered {
            if let Some(previous) = self.current.replace(key).filter(|p| *p != key)
                && let Some(wash) = self.washes.get_mut(&previous)
            {
                wash.to(0., t.spring(Preset::HoverSwitch));
            }
            self.washes
                .entry(key)
                .or_insert_with(|| Animated::unit(0.))
                .to(1., t.spring(arrive));
        } else {
            if self.current == Some(key) {
                self.current = None;
            }
            if let Some(wash) = self.washes.get_mut(&key)
                && wash.target[0] != 0.
            {
                wash.to(0., t.spring(leave));
            }
        }
    }
    /// The control the pointer is over, if it washes.
    pub fn current(&self) -> Option<K> {
        self.current
    }
    /// As [`Self::hover`], at once: a hover that a scroll moved (AppKit
    /// moves no hover while a view scrolls; the view's next full draw shows
    /// where it is, with no wash animating every frame meanwhile).
    pub fn set(&mut self, key: K, hovered: bool) {
        if hovered {
            if let Some(previous) = self.current.replace(key).filter(|p| *p != key) {
                self.washes.remove(&previous);
            }
            self.washes.insert(key, Animated::unit(1.));
        } else {
            if self.current == Some(key) {
                self.current = None;
            }
            self.washes.remove(&key);
        }
    }
    /// Every wash where it is heading, at once (a scroll began: no wash
    /// animates while a view scrolls, and none is left fading over it).
    pub fn finish(&mut self) {
        self.washes.retain(|_, w| w.target[0] > 0.);
        for w in self.washes.values_mut() {
            *w = Animated::unit(w.target[0]);
        }
    }
    /// Wash amount, 0–1.
    pub fn amount(&self, key: K) -> f32 {
        self.washes.get(&key).map_or(0., |w| w.get().clamp(0., 1.))
    }
    fn step(&mut self, dt: f32) -> bool {
        let mut moving = false;
        self.washes.retain(|_, w| {
            moving |= w.step(dt);
            w.moving() || w.get() > 0.
        });
        moving
    }
}

/// Hover washes a view paints as live fills
/// ([`gpui::Window::paint_live_quad`]): each frame of one fills its quads
/// again and draws no view, so a pointer crossing a panel costs the panel
/// nothing.
pub struct Washes<K>(Rc<RefCell<Washing<K>>>);
struct Washing<K> {
    hovers: Hovers<K>,
    clock: Clock,
    /// When the frames that step the washes last ran (a window that closed
    /// or is covered runs no more of them).
    stepped: Option<Instant>,
}
impl<K> Clone for Washes<K> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<K> Default for Washes<K> {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Washing {
            hovers: Hovers::default(),
            clock: Clock::default(),
            stepped: None,
        })))
    }
}
impl<K: Copy + Eq + Hash + 'static> Washes<K> {
    /// [`Hovers::hover`], animated in `window`.
    pub fn hover(&self, key: K, hovered: bool, t: &Tokens, window: &Window) {
        let now = Instant::now();
        let running = {
            let mut w = self.0.borrow_mut();
            w.hovers.hover(key, hovered, t);
            let running = w
                .stepped
                .is_some_and(|at| now.saturating_duration_since(at).as_millis() < 250);
            if !running {
                w.clock.rest();
                w.clock.tick(now);
                w.stepped = Some(now);
            }
            running
        };
        if !running {
            self.clone().step(window);
        }
    }
    /// [`Hovers::set`], shown in the next frame.
    pub fn set(&self, key: K, hovered: bool, window: &Window) {
        self.0.borrow_mut().hovers.set(key, hovered);
        window.refresh_live_fills();
    }
    /// [`Hovers::finish`]; the frame that scrolls shows it.
    pub fn finish(&self) {
        self.0.borrow_mut().hovers.finish();
    }
    pub fn current(&self) -> Option<K> {
        self.0.borrow().hovers.current()
    }
    pub fn amount(&self, key: K) -> f32 {
        self.0.borrow().hovers.amount(key)
    }
    fn step(self, window: &Window) {
        window.on_next_frame(move |window, _| {
            let moving = {
                let mut w = self.0.borrow_mut();
                let now = Instant::now();
                let dt = w.clock.tick(now);
                let moving = w.hovers.step(dt);
                w.stepped = moving.then_some(now);
                moving
            };
            window.refresh_live_fills();
            if moving {
                self.step(window);
            }
        });
    }
}

/// A selection that slides between items (a segment, a tab): x, y, width,
/// height, springing on `Preset::Layout` from wherever it is. `item` is the
/// item it rests on or is heading for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Glide {
    rect: Option<Animated<4>>,
    item: u64,
}
impl Glide {
    /// Head for `item` at `bounds`; the first target is taken at once, and so
    /// is a new place for the same item (a layout change, not a selection).
    pub fn to(&mut self, item: u64, bounds: Bounds<Pixels>, t: &Tokens) {
        let target = [
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        ];
        match &mut self.rect {
            Some(rect) if self.item != item => {
                rect.animate_to(target, t.spring(Preset::Layout));
            }
            Some(rect) if rect.target != target => rect.snap(target),
            Some(_) => {}
            None => self.rect = Some(Animated::new(target, Spring::SNAP, POINT_PRECISION)),
        }
        self.item = item;
    }
    /// Whether the selection is on its way to `item` rather than resting on it.
    pub fn travelling(&self, item: u64) -> bool {
        self.rect
            .is_some_and(|rect| self.item != item || rect.moving())
    }
    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.rect.map(|r| {
            let [x, y, w, h] = r.value;
            Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(w), px(h)))
        })
    }
    fn step(&mut self, dt: f32) -> bool {
        self.rect.as_mut().is_some_and(|r| r.step(dt))
    }
}

/// One owner's animated state and frame clock. Glides and values are shared
/// with the elements that set their targets while painting.
pub struct Motion<K> {
    pub hovers: Hovers<K>,
    pub glides: Rc<RefCell<HashMap<K, Glide>>>,
    /// Single animated numbers (a switch knob, a disclosure, a sheet's height).
    pub values: Rc<RefCell<HashMap<K, Animated<1>>>>,
    /// Surfaces that spring in when they appear and out before they go
    /// (a floating panel): 0 hidden … 1 shown.
    presences: HashMap<K, Animated<1>>,
    clock: Clock,
}
impl<K> Default for Motion<K> {
    fn default() -> Self {
        Self {
            hovers: Hovers::default(),
            glides: Rc::default(),
            values: Rc::default(),
            presences: HashMap::new(),
            clock: Clock::default(),
        }
    }
}
impl<K: Copy + Eq + Hash> Motion<K> {
    /// How present `key` is (0–1): a surface seen for the first time starts
    /// at 0 and springs in (`Preset::Enter`); one marked `shown: false`
    /// springs out (`Preset::Exit`) while its owner keeps it on screen.
    pub fn presence(&mut self, key: K, shown: bool, t: &Tokens) -> f32 {
        let target = if shown { 1. } else { 0. };
        let a = self
            .presences
            .entry(key)
            .or_insert_with(|| Animated::unit(0.));
        if a.target[0] != target {
            a.to(
                target,
                t.spring(if shown { Preset::Enter } else { Preset::Exit }),
            );
        }
        a.get().clamp(0., 1.)
    }
    /// Step everything to now; ask for another frame only while moving.
    pub fn frame(&mut self, window: &mut Window) {
        let dt = self.clock.tick(Instant::now());
        let mut moving = self.hovers.step(dt);
        for presence in self.presences.values_mut() {
            moving |= presence.step(dt);
        }
        for glide in self.glides.borrow_mut().values_mut() {
            moving |= glide.step(dt);
        }
        for value in self.values.borrow_mut().values_mut() {
            moving |= value.step(dt);
        }
        if moving {
            window.request_animation_frame();
        } else {
            self.clock.rest();
        }
    }
    /// Hover wash amounts by key, for a [`crate::kit::Kit`] built this frame.
    pub fn washes(&self) -> HashMap<K, f32> {
        self.hovers
            .washes
            .iter()
            .map(|(key, wash)| (*key, wash.get().clamp(0., 1.)))
            .collect()
    }
}
/// The value at `key` heading for `target` on `spring`, as it is now; a new
/// key starts at its target. The owner's [`Motion::frame`] steps it.
pub fn animate(
    values: &RefCell<HashMap<u64, Animated<1>>>,
    key: u64,
    target: f32,
    spring: Spring,
) -> f32 {
    let mut values = values.borrow_mut();
    let value = values.entry(key).or_insert_with(|| Animated::unit(target));
    if value.target[0] != target {
        value.to(target, spring);
    }
    value.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settle(m: &mut Motion<u32>, seconds: f32) {
        let mut t = 0.;
        while t < seconds {
            for p in m.presences.values_mut() {
                p.step(1. / 120.);
            }
            t += 1. / 120.;
        }
    }
    #[test]
    fn a_surface_springs_in_when_it_appears_and_out_while_closing() {
        let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
        let mut m = Motion::<u32>::default();
        // First seen: starts hidden, then springs in.
        assert_eq!(m.presence(7, true, &t), 0.);
        settle(&mut m, 0.05);
        let partway = m.presence(7, true, &t);
        assert!(partway > 0. && partway < 1., "{partway}");
        settle(&mut m, 1.);
        assert!(m.presence(7, true, &t) > 0.99);
        // Marked closing: it springs out (faster than it came in).
        m.presence(7, false, &t);
        settle(&mut m, 0.4);
        assert!(m.presence(7, false, &t) < 0.01);
    }
    /// PM-732: while a view scrolls its washes do not animate: a scroll
    /// finishes them where they head, and a hover it moves is set at once.
    #[test]
    fn a_scroll_leaves_no_wash_animating() {
        let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
        let mut h = Hovers::<u32>::default();
        h.hover(1, true, &t);
        h.step(0.02);
        h.hover(2, true, &t);
        assert!(h.step(0.01), "a wash in, another fading out");
        h.finish();
        assert!(!h.step(0.01), "nothing moves after the scroll began");
        assert_eq!((h.amount(1), h.amount(2)), (0., 1.));
        h.set(3, true);
        assert!(!h.step(0.01), "a hover the scroll moved is set at once");
        assert_eq!((h.amount(2), h.amount(3)), (0., 1.));
    }
}
