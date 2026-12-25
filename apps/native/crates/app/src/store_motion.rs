use gpui::Window;
use pm_design::{
    Tokens,
    motion::{Animated, Clock, Spring},
};
use std::time::Instant;

/// v1 page-motion.ts uses a 24 pt, 200 ms cubic-out. Retain its travel and
/// timing with a non-bouncing spring so a new destination can take over.
const PAGE_TRAVEL: f32 = 24.;
const PAGE_SECONDS: f64 = 0.2;
const SIDEBAR_SECONDS: f64 = 0.24;
const SETTLE_SECONDS: f64 = 0.18;
const SHIMMER_SECONDS: f32 = 1.6;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Skeleton {
    Catalogue,
    Library,
    Detail,
    Profile,
}

/// A part of the listing's page whose content changes in place.
#[derive(Clone, Copy)]
pub(super) enum Swap {
    /// The table under its developer row: facts, or the release's files.
    Rows,
    /// The card under the table: About, or an open file.
    Card,
}

pub(super) struct StoreMotion {
    page: Animated<2>,
    fade: Animated,
    agent_sidebar: Animated,
    placeholder: Option<Skeleton>,
    rows: Animated,
    card: Animated,
    phase: f32,
    clock: Clock,
}

impl Default for StoreMotion {
    fn default() -> Self {
        Self {
            page: Animated::new([0., 1.], Spring::SNAP, 0.005),
            fade: Animated::unit(1.),
            agent_sidebar: Animated::unit(0.),
            placeholder: None,
            rows: Animated::unit(1.),
            card: Animated::unit(1.),
            phase: 0.,
            clock: Clock::default(),
        }
    }
}

impl StoreMotion {
    pub fn set_agent_sidebar(&mut self, open: bool, reduced: bool) {
        let target = if open { 1. } else { 0. };
        if reduced {
            self.agent_sidebar.snap([target]);
        } else {
            self.agent_sidebar
                .to(target, Spring::settling(SIDEBAR_SECONDS));
        }
    }

    pub fn navigate(&mut self, direction: f32, reduced: bool) {
        self.placeholder = None;
        self.fade.snap([1.]);
        if reduced || direction == 0. {
            self.page.snap([0., 1.]);
        } else {
            let spring = Spring::settling(PAGE_SECONDS);
            if !self.page.moving() {
                let distance = PAGE_TRAVEL * direction;
                self.page.snap([distance, 0.]);
                // Start with the velocity of v1's cubic-out.
                self.page.velocity = [-distance * 15., 15.];
            }
            self.page.animate_to([0., 1.], spring);
        }
    }

    /// New content in a part of the page settles in, as loaded content does.
    pub fn swap(&mut self, part: Swap, t: &Tokens) {
        let duration = if t.accessibility.reduce_motion {
            t.motion.reduced
        } else {
            SETTLE_SECONDS
        };
        let value = self.swapped(part);
        value.snap([0.]);
        value.to(1., Spring::settling(duration));
    }

    pub fn swap_opacity(&self, part: Swap) -> f32 {
        match part {
            Swap::Rows => self.rows.get(),
            Swap::Card => self.card.get(),
        }
        .clamp(0., 1.)
    }

    fn swapped(&mut self, part: Swap) -> &mut Animated {
        match part {
            Swap::Rows => &mut self.rows,
            Swap::Card => &mut self.card,
        }
    }

    pub fn frame(&mut self, loading: Option<Skeleton>, t: &Tokens, window: &mut Window) {
        let dt = self.clock.tick(Instant::now());
        let reduced = t.accessibility.reduce_motion;
        if reduced {
            self.page.snap([0., 1.]);
            let sidebar_target = self.agent_sidebar.target[0];
            self.agent_sidebar.snap([sidebar_target]);
        }
        let mut moving = self.page.step(dt);
        moving |= self.agent_sidebar.step(dt);
        moving |= self.rows.step(dt);
        moving |= self.card.step(dt);
        if let Some(kind) = loading {
            if self.placeholder != Some(kind) {
                self.phase = 0.;
            }
            self.placeholder = Some(kind);
            self.fade.snap([0.]);
            if !reduced {
                self.phase = (self.phase + dt / SHIMMER_SECONDS).fract();
                moving = true;
            }
        } else if self.placeholder.is_some() {
            if self.fade.target[0] == 0. {
                let duration = if reduced {
                    t.motion.reduced
                } else {
                    SETTLE_SECONDS
                };
                self.fade.to(1., Spring::settling(duration));
            }
            moving |= self.fade.step(dt);
            if !self.fade.moving() {
                self.placeholder = None;
            }
        }
        if moving {
            window.request_animation_frame();
        } else {
            self.clock.rest();
        }
    }

    pub fn page(&self) -> (f32, f32) {
        (self.page.value[0], self.page.value[1].clamp(0., 1.))
    }

    pub fn fade(&self) -> f32 {
        self.fade.get().clamp(0., 1.)
    }

    pub fn placeholder(&self) -> Option<Skeleton> {
        self.placeholder
    }

    pub fn phase(&self) -> f32 {
        self.phase
    }

    pub fn agent_sidebar(&self) -> f32 {
        self.agent_sidebar.get().clamp(0., 1.)
    }
}
