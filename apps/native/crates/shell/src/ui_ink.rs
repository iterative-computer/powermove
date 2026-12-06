//! Re-ink: how any change to the editor's UI appears.
//!
//! A UI edit (an interface mod, a preset, a theme, a toolbar or panel-header
//! change) never pops in. Every region it changes runs the panel build's dot
//! language backwards and forwards: its crisp pixels break into the
//! [`Filter::DotMatrix`] grid and coarsen to the 16pt generation, the editor
//! swaps to the new UI while every changed region is at its coarsest, and the
//! new UI refines (`pm_design::dots::detail`, 0.82s) and resolves
//! (`pm_design::dots::resolve`, 0.7s) exactly like an agent-built panel.
//! Regions start in a wave from the Agent panel.
//!
//! Everything runs in the GPU filter on isolated content: no CPU dots, and an
//! idle editor pays nothing (the filter is identity once resolved).
use gpui::Filter;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

/// Crisp to coarsest dots, per region.
pub const BREAK: f32 = 0.36;
/// Farthest region's delay behind the nearest, both ways.
pub const WAVE: f32 = 0.32;
/// The coarsest dot detail held across the swap (only the first generation).
const COARSE: f32 = 0.35;
/// Finest generation a whole panel reaches (8pt). Finer generations of the
/// accent-hot dots merge into a solid wash on an opaque panel.
const FINEST: f32 = 2.2;
/// The crisp UI starts resolving this far into a region's ink, overlapping
/// the refine, and takes this long.
const RESOLVE_AT: f32 = 0.22;
const RESOLVE_FOR: f32 = 0.62;
/// A rapid follow-up edit within this window joins the pending swap.
const SETTLE: f32 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    /// Changed regions are breaking into dots; the swap waits for all.
    Break { at: Instant },
    /// The new UI is inking in.
    Ink { at: Instant },
}

/// Which parts of the editor a change touches.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Regions {
    #[default]
    None,
    /// Theme, control styles or layout: everything the GPU can picture.
    All,
    /// Named regions only (`panel:<id>`, `status`, `rail:<target>`, `float:<id>`, `toolbar`).
    Some(BTreeSet<String>),
}
impl Regions {
    fn contains(&self, key: &str) -> bool {
        match self {
            Regions::None => false,
            Regions::All => true,
            Regions::Some(set) => set.contains(key),
        }
    }
    fn merge(&mut self, other: Regions) {
        *self = match (std::mem::take(self), other) {
            (Regions::All, _) | (_, Regions::All) => Regions::All,
            (Regions::None, o) | (o, Regions::None) => o,
            (Regions::Some(mut a), Regions::Some(b)) => {
                a.extend(b);
                Regions::Some(a)
            }
        };
    }
}

pub struct UiInk<P> {
    phase: Phase,
    regions: Regions,
    /// The UI the editor will show at the swap; readers see it already.
    pub pending: Option<P>,
    /// Wave origin, window points (the Agent panel's centre when it shows).
    origin: (f32, f32),
    /// Every region's rect last frame, for the wave origin and delays.
    rects: RefCell<HashMap<String, (f32, f32, f32, f32)>>,
    span: f32,
    last_edit: Option<Instant>,
}

impl<P> Default for UiInk<P> {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            regions: Regions::None,
            pending: None,
            origin: (0., 0.),
            rects: RefCell::new(HashMap::new()),
            span: 1.,
            last_edit: None,
        }
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

impl<P> UiInk<P> {
    /// Remember where a region drew this frame.
    pub fn place(&self, key: &str, rect: (f32, f32, f32, f32)) {
        self.rects.borrow_mut().insert(key.to_owned(), rect);
    }
    /// Seconds since the break started (0 outside a break).
    pub fn break_elapsed(&self, now: Instant) -> f32 {
        match self.phase {
            Phase::Break { at } => now.saturating_duration_since(at).as_secs_f32(),
            _ => 0.,
        }
    }
    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }
    pub fn swapping(&self) -> bool {
        matches!(self.phase, Phase::Break { .. })
    }
    /// Seconds from the start of the break to the swap.
    pub fn swap_after(&self) -> f32 {
        BREAK + WAVE
    }
    /// A UI edit arrived. Returns true if a new break started (schedule the
    /// swap); false if it joined one already under way.
    pub fn edit(&mut self, next: P, regions: Regions, now: Instant) -> bool {
        self.pending = Some(next);
        self.last_edit = Some(now);
        match self.phase {
            Phase::Break { .. } => {
                self.regions.merge(regions);
                false
            }
            _ => {
                // Inking regions keep their place in the wave; the new break
                // starts from wherever they are (crisp or nearly so).
                self.regions = regions;
                self.origin = self
                    .rects
                    .borrow()
                    .get("panel:agent")
                    .map(|r| (r.0 + r.2 / 2., r.1 + r.3 / 2.))
                    .unwrap_or((0., 0.));
                let rects: Vec<_> = self.rects.borrow().values().copied().collect();
                self.span = rects.iter().map(|r| self.distance(*r)).fold(1., f32::max);
                self.phase = Phase::Break { at: now };
                true
            }
        }
    }
    /// UI that already changed (a workspace switched, another window or an
    /// extension relaid the panels): nothing is left to break, so it shows
    /// at its coarsest and inks in from this frame.
    pub fn reveal(&mut self, regions: Regions, now: Instant) {
        match self.phase {
            // The swap under way will ink these too.
            Phase::Break { .. } => self.regions.merge(regions),
            _ => {
                self.regions.merge(regions);
                self.origin = self
                    .rects
                    .borrow()
                    .get("panel:agent")
                    .map(|r| (r.0 + r.2 / 2., r.1 + r.3 / 2.))
                    .unwrap_or((0., 0.));
                let rects: Vec<_> = self.rects.borrow().values().copied().collect();
                self.span = rects.iter().map(|r| self.distance(*r)).fold(1., f32::max);
                self.phase = Phase::Ink { at: now };
            }
        }
    }
    /// Whether an edit arrived so recently that the swap should wait for
    /// the agent's next step (a rollback or a correction).
    pub fn settling(&self, now: Instant) -> bool {
        self.last_edit
            .is_some_and(|at| now.saturating_duration_since(at).as_secs_f32() < SETTLE)
    }
    /// The swap happened: the new UI shows and starts inking.
    pub fn swapped(&mut self, now: Instant) -> Option<P> {
        self.phase = Phase::Ink { at: now };
        self.pending.take()
    }
    fn distance(&self, r: (f32, f32, f32, f32)) -> f32 {
        let c = (r.0 + r.2 / 2., r.1 + r.3 / 2.);
        ((c.0 - self.origin.0).powi(2) + (c.1 - self.origin.1).powi(2)).sqrt()
    }
    fn delay(&self, key: &str) -> f32 {
        let rect = self.rects.borrow().get(key).copied();
        rect.map_or(0., |r| self.distance(r) / self.span.max(1.) * WAVE)
    }
    /// End the transition once every region has resolved.
    pub fn tick(&mut self, now: Instant) {
        if let Phase::Ink { at } = self.phase {
            let done = WAVE + RESOLVE_AT + RESOLVE_FOR + 0.05;
            if now.saturating_duration_since(at).as_secs_f32() >= done {
                self.phase = Phase::Idle;
                self.regions = Regions::None;
            }
        }
    }
    /// The region's dot filter this frame, or nothing if it shows crisp.
    pub fn filter(&self, key: &str, now: Instant, accent: u32, ground: u32) -> Option<Filter> {
        if !self.regions.contains(key) {
            return None;
        }
        let delay = self.delay(key);
        // Softer embers than a single inking control: a panel is all coverage.
        let accent = pm_design::mix(accent, ground, 0.35);
        let (detail, resolve) = match self.phase {
            Phase::Idle => return None,
            Phase::Break { at } => {
                let a = now.saturating_duration_since(at).as_secs_f32() - delay;
                if a <= 0. {
                    return None;
                }
                let k = smooth(a / BREAK);
                // Crisp gives way to dots in the first half, which then coarsen.
                (FINEST + (COARSE - FINEST) * k, 1. - smooth(a / (BREAK * 0.45)))
            }
            Phase::Ink { at } => {
                // Inking leaves the wave in the same order it entered.
                let a = now.saturating_duration_since(at).as_secs_f32() - delay;
                if a <= 0. {
                    (COARSE, 0.)
                } else {
                    let d = pm_design::dots::detail(a).clamp(COARSE, FINEST);
                    let r = smooth((a - RESOLVE_AT) / RESOLVE_FOR);
                    (d, r)
                }
            }
        };
        let filter = Filter::DotMatrix {
            detail,
            resolve,
            accent,
        };
        (!filter.is_identity()).then_some(filter)
    }
    /// Native toolbar opacity this frame: it fades with the wave, since a
    /// GPU filter cannot picture AppKit views.
    pub fn toolbar_alpha(&self, now: Instant) -> f64 {
        if !self.regions.contains("toolbar") {
            return 1.;
        }
        let delay = self.delay("toolbar");
        match self.phase {
            Phase::Idle => 1.,
            Phase::Break { at } => {
                let a = now.saturating_duration_since(at).as_secs_f32() - delay;
                f64::from(1. - smooth(a / BREAK))
            }
            Phase::Ink { at } => {
                let a = now.saturating_duration_since(at).as_secs_f32() - delay;
                f64::from(smooth(a / pm_design::dots::REFINE_SECONDS))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ink() -> UiInk<u8> {
        let mut ink = UiInk::default();
        ink.place("panel:agent", (0., 0., 100., 100.));
        ink.place("panel:viewer", (400., 0., 400., 300.));
        ink
    }

    #[test]
    fn only_changed_regions_break_and_the_swap_waits_for_all() {
        let mut ink = ink();
        let t0 = Instant::now();
        let mut set = BTreeSet::new();
        set.insert("panel:viewer".to_owned());
        assert!(ink.edit(1, Regions::Some(set), t0));
        assert!(ink.filter("panel:agent", t0 + Duration::from_millis(300), 0xff6b1f, 0).is_none());
        // The far region starts later but is coarse by the swap.
        let at_swap = t0 + Duration::from_secs_f32(ink.swap_after());
        match ink.filter("panel:viewer", at_swap, 0, 0) {
            Some(Filter::DotMatrix { detail, resolve, .. }) => {
                assert!(detail <= COARSE + 0.01, "{detail}");
                assert!(resolve < 0.01);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(ink.swapped(at_swap), Some(1));
        // Then it refines and resolves to crisp (identity, no filter).
        let end = at_swap + Duration::from_secs_f32(WAVE + 1.6);
        assert!(ink.filter("panel:viewer", end, 0, 0).is_none());
        ink.tick(end);
        assert!(!ink.active());
    }

    #[test]
    fn a_follow_up_edit_joins_the_pending_swap() {
        let mut ink = ink();
        let t0 = Instant::now();
        assert!(ink.edit(1, Regions::All, t0));
        assert!(!ink.edit(2, Regions::None, t0 + Duration::from_millis(50)));
        assert_eq!(ink.pending, Some(2));
        assert!(ink.settling(t0 + Duration::from_millis(100)));
    }
}

fn same<T: serde::Serialize>(a: &T, b: &T) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

/// The regions an edit from `before` to `after` changes on screen.
pub fn regions(
    before: &crate::control_plane::EditorControlPlane,
    after: &crate::control_plane::EditorControlPlane,
) -> Regions {
    // Theme, control styles and layout reach every surface.
    if !same(&before.theme, &after.theme)
        || !same(&before.controls, &after.controls)
        || !same(&before.layout, &after.layout)
        || before.maximized_panel != after.maximized_panel
        || before.active_workspace_id != after.active_workspace_id
    {
        return Regions::All;
    }
    let (b, a) = (&before.chrome, &after.chrome);
    let mut set = BTreeSet::new();
    if !same(&b.toolbar, &a.toolbar) || before.active_tool != after.active_tool {
        set.insert("toolbar".to_owned());
    }
    if !same(&b.status_bar, &a.status_bar) {
        set.insert("status".to_owned());
    }
    if !same(&b.timeline, &a.timeline) {
        set.insert("panel:timeline".to_owned());
    }
    for key in b.panel_headers.keys().chain(a.panel_headers.keys()) {
        if !same(&b.panel_headers.get(key), &a.panel_headers.get(key)) {
            set.insert(format!("panel:{key}"));
        }
    }
    for key in b.floating_panels.keys().chain(a.floating_panels.keys()) {
        if !same(&b.floating_panels.get(key), &a.floating_panels.get(key)) {
            set.insert(format!("float:{key}"));
        }
    }
    if set.is_empty() { Regions::None } else { Regions::Some(set) }
}
