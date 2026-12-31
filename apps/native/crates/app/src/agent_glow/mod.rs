//! The agent's glow around the viewer's picture (pm-design `agent_glow`):
//! while an agent's script edits the composition the viewer shows,
//! a steady tint marks the corners of the surround. It lives under
//! the viewer's opaque Metal layer, so it never touches one pixel of the
//! picture, and it is Core Animation only: the app does no work per frame,
//! and nothing at all while it is off.
//!
//! The signal is two things the app already sees: a script starting and
//! finishing (MCP `run_script` and Aero `script`, counted by [`script`]) and
//! the kernel's published changes, by origin and path. A script that never
//! writes the viewed composition never lights it; nor does one that ends
//! before the edit has run for `delay`.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;
use pm_design::AgentGlow;
use pm_kernel::{Origin, document::Change, document::ChangeCause};
use pm_model::PathPart;
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

/// How often an engaged glow looks at its inputs. Nothing polls while idle.
pub const TICK: Duration = Duration::from_millis(50);

pub use crate::mcp::agent_scripts::{Scripts, scripts};

thread_local! {
    static PRESSED: Cell<bool> = const { Cell::new(false) };
}
/// The person pressed (or released) in the viewer: a drag hides the glow.
pub fn viewer_pressed(on: bool) {
    PRESSED.with(|p| p.set(on));
}
pub fn is_pressed() -> bool {
    PRESSED.with(Cell::get)
}

/// Whether `change` is an agent's write under the composition the viewer
/// shows (`comps/<id>/…`, or the root's `layers` for a project kept at
/// the root). Panels, the workspace, media and other compositions don't count.
pub fn writes_viewed(change: &Change, viewed: Option<&str>) -> bool {
    let origin = match &change.cause {
        ChangeCause::Edit { origin, .. }
        | ChangeCause::Write { origin, .. }
        | ChangeCause::Restore { origin, .. } => *origin,
        _ => return false,
    };
    if !matches!(origin, Origin::Agent | Origin::Mcp) {
        return false;
    }
    let key =
        |part: Option<&PathPart>, want: &str| matches!(part, Some(PathPart::Key(k)) if *k == want);
    change.ops.iter().any(|op| {
        let path = op.path();
        match viewed {
            Some(comp) => key(path.first(), "comps") && key(path.get(1), comp),
            None => key(path.first(), "layers"),
        }
    })
}

/// What the glow does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Off,
    On,
    /// A drag, scrub or playback: out of the way, quickly.
    Hidden,
}

/// When the glow shows: an agent script's write to the viewed composition
/// starts it; it shows once that edit has run for `delay` with its script
/// still running, holds for `tail` after the script ends, then goes.
#[derive(Debug, Default)]
pub struct Trigger {
    /// The first write of this edit.
    since: Option<Instant>,
    /// The script generation that wrote last.
    generation: u64,
    /// The edit was last seen alive (a write, or its script running).
    last: Option<Instant>,
    shown: bool,
}
impl Trigger {
    /// An agent's write to the viewed composition. Counts only while a script
    /// runs. `true` when this starts an edit (the caller starts ticking).
    pub fn write(&mut self, now: Instant, scripts: Scripts) -> bool {
        if scripts.running == 0 {
            return false;
        }
        self.generation = scripts.generation;
        self.last = Some(now);
        let started = self.since.is_none();
        self.since.get_or_insert(now);
        started
    }
    pub fn engaged(&self) -> bool {
        self.since.is_some()
    }
    fn editing(&self, scripts: Scripts) -> bool {
        scripts.running > 0 && scripts.generation == self.generation
    }
    pub fn tick(&mut self, now: Instant, scripts: Scripts, quiet: bool, glow: &AgentGlow) -> Look {
        let Some(since) = self.since else {
            return Look::Off;
        };
        let editing = self.editing(scripts);
        if editing {
            self.last = Some(now);
        }
        let settling = self
            .last
            .is_some_and(|last| now.duration_since(last).as_secs_f64() < glow.tail);
        if !self.shown && editing && now.duration_since(since).as_secs_f64() >= glow.delay {
            self.shown = true;
        }
        // Gone once the edit stops, unless it is shown and still settling.
        if !(editing || self.shown && settling) {
            *self = Self::default();
            return Look::Off;
        }
        match (self.shown, quiet) {
            (false, _) => Look::Off,
            (true, true) => Look::Hidden,
            (true, false) => Look::On,
        }
    }
}

/// One corner's glow: premultiplied RGBA, `size` pixels square, the agent's
/// colour at the centre cooling to `ember` as it falls off, with
/// interleaved-gradient-noise dither so the falloff never bands and carries
/// a fine grain.
pub fn blob(size: usize, color: u32, ember: u32, peak: f32) -> Vec<u8> {
    let rgb = |c: u32| [16, 8, 0].map(|s| ((c >> s) & 255) as f32 / 255.);
    let (hot, cool) = (rgb(color), rgb(ember));
    let mut out = vec![0u8; size * size * 4];
    let half = size as f32 / 2.;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5 - half) / half;
            let dy = (y as f32 + 0.5 - half) / half;
            let d = (dx * dx + dy * dy).sqrt();
            if d >= 1. {
                continue;
            }
            // A light's falloff: a soft Gaussian, eased to nothing at the rim.
            let fall = (-4.5 * d * d).exp() * (1. - d).sqrt();
            let a = peak * fall;
            let n = ign(x as f32, y as f32) - 0.5;
            let i = (y * size + x) * 4;
            // About a level of dither everywhere, a fine grain where it glows.
            let grain = 1.2 + 2.4 * fall;
            let q = |v: f32| (v * 255. + n * grain).round().clamp(0., 255.) as u8;
            let alpha = q(a);
            // Cooled to the ember by six tenths of the way out: the light
            // that runs along the edges is the deeper red, never dim orange.
            let e = (d / 0.6).min(1.);
            let t = e * e * (3. - 2. * e);
            for c in 0..3 {
                out[i + c] = q((hot[c] * (1. - t) + cool[c] * t) * a).min(alpha);
            }
            out[i + 3] = alpha;
        }
    }
    out
}
/// Interleaved gradient noise: a blue-noise-like threshold in [0, 1).
fn ign(x: f32, y: f32) -> f32 {
    (52.982_92 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract()
}

/// A corner glow's side in points for a viewer `w` by `h`.
pub fn corner_side(w: f64, h: f64, glow: &AgentGlow) -> f64 {
    (w.min(h) * glow.reach as f64 * 2.).max(1.)
}

/// The texture asked for: pixels square, colours, peak.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texture {
    pub pixels: usize,
    pub color: u32,
    pub ember: u32,
    pub peak: f32,
}


#[cfg(test)]
mod tests;
