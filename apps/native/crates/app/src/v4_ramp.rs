//! The colour ramp editor (kit `ramp-editor`): the ramp as the effect draws
//! it, and its stops hung under it. A press on the ramp places a stop in the
//! colour it lands on; a stop drags along (Shift: every twentieth; Option:
//! finely), leaves the ramp when pulled away from it, and opens its colour
//! with a double-click. `v4_grade` runs the drags.
use crate::colour_picker::paint_checker;
use gpui::{
    Bounds, ContentMask, Corners, PaintQuad, Pixels, Point, Rgba, Window, linear_color_stop,
    linear_gradient, point, px, rgb, rgba, size,
};
use pm_design::Tokens;
use pm_fx_defs::{
    handles::{MAX_STOPS, Stop},
    ramp::{self, Blend},
};
use pm_shell::grade::Look;

/// A stop's side, and how far it stands up into the ramp's lower edge.
const STOP: f32 = 12.;
const OVERLAP: f32 = 5.5;
/// Its white ring, and the accent ring round the picked one.
const RING: f32 = 1.5;
/// How far from the ramp a stop lets go of it, as in the viewer.
const AWAY: f32 = 24.;

/// What the panel published: the stops, their blend and the picked one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ramp {
    pub stops: Vec<Stop>,
    pub blend: Blend,
    pub picked: usize,
}
/// A stop under the hand.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub index: usize,
    /// The stops when the press began.
    from: Vec<Stop>,
    at: Point<Pixels>,
    /// The stops now, without the held one while it is off the ramp.
    pub live: Vec<Stop>,
    pub leaving: bool,
}

pub(super) fn height(t: &Tokens) -> f32 {
    t.metrics.field + STOP - OVERLAP + RING
}
/// The ramp itself, inset so the stops at its ends show whole.
fn bar(b: Bounds<Pixels>, t: &Tokens) -> Bounds<Pixels> {
    let side = px(STOP / 2. + RING);
    Bounds::new(
        b.origin + point(side, px(0.)),
        size((b.size.width - side * 2.).max(px(1.)), px(t.metrics.field)),
    )
}
fn place(b: Bounds<Pixels>, x: Pixels) -> f64 {
    f64::from(f32::from(x - b.left()) / f32::from(b.size.width))
}
fn colour(c: [f64; 4], alpha: f32) -> Rgba {
    let channel = |v: f64| (v.clamp(0., 1.) * 255.).round() as u32;
    let a = (c[3].clamp(0., 1.) as f32 * alpha * 255.).round() as u32;
    rgba(channel(c[0]) << 24 | channel(c[1]) << 16 | channel(c[2]) << 8 | a)
}

impl Held {
    /// A press at `at`: the stop there (the picked one of two together), or
    /// a new one, and whether it is new. `None` where a full ramp takes none.
    pub fn press(
        ramp: &Ramp,
        bounds: Bounds<Pixels>,
        at: Point<Pixels>,
        t: &Tokens,
    ) -> Option<(Self, bool)> {
        let b = bar(bounds, t);
        let away = |s: &Stop| {
            (b.left() + b.size.width * s.position as f32 - at.x)
                .abs()
                .as_f32()
        };
        let near = ramp
            .stops
            .iter()
            .enumerate()
            .filter(|(_, s)| away(s) <= STOP / 2. + RING)
            .min_by(|(i, a), (j, b)| {
                away(a)
                    .total_cmp(&away(b))
                    .then((*j == ramp.picked).cmp(&(*i == ramp.picked)))
            })
            .map(|(i, _)| i);
        let mut stops = ramp.stops.clone();
        let (index, new) = match near {
            Some(i) => (i, false),
            None if stops.len() < MAX_STOPS => (
                ramp::add(&mut stops, precise(place(b, at.x)), ramp.blend)?,
                true,
            ),
            None => return None,
        };
        let held = Self {
            index,
            from: stops.clone(),
            at,
            live: stops,
            leaving: false,
        };
        Some((held, new))
    }
    /// The hand moved to `at`.
    pub fn drag(
        &mut self,
        bounds: Bounds<Pixels>,
        at: Point<Pixels>,
        snap: bool,
        fine: bool,
        t: &Tokens,
    ) {
        let b = bar(bounds, t);
        let below = bounds.bottom() + px(AWAY);
        self.leaving = self.from.len() > 2 && (at.y < b.top() - px(AWAY) || at.y > below);
        self.live = self.from.clone();
        if self.leaving {
            self.live.remove(self.index);
            return;
        }
        let by = place(b, at.x) - place(b, self.at.x);
        let to = self.from[self.index].position + by * if fine { 0.1 } else { 1. };
        let to = if snap {
            (to * 20.).round() / 20.
        } else {
            precise(to)
        };
        self.live[self.index].position = to.clamp(0., 1.);
    }
}
fn precise(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}

/// Where the ramp's drawing breaks, 0 to 1: its stops, and enough places
/// between them to follow the blend.
fn breaks(stops: &[Stop], blend: Blend) -> Vec<f64> {
    let mut at = vec![0., 1.];
    let mut last = 0.;
    for s in stops.iter().chain([&Stop {
        position: 1.,
        color: [0.; 4],
    }]) {
        let parts = match blend {
            Blend::Rgb => 1,
            Blend::Steps => 2,
            _ => 12,
        };
        at.extend(
            (1..=parts).map(|i| last + (s.position - last) * f64::from(i) / f64::from(parts)),
        );
        last = s.position;
    }
    at.sort_by(f64::total_cmp);
    at.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    at
}

pub(super) fn paint(
    bounds: Bounds<Pixels>,
    ramp: &Ramp,
    held: Option<&Held>,
    look: Look,
    t: &Tokens,
    window: &mut Window,
) {
    let alpha = if look.disabled { 0.5 } else { 1. };
    let stops = held.map_or(&ramp.stops, |h| &h.live);
    let order = ramp::sorted(stops);
    let b = bar(bounds, t);
    let radius = t.metrics.control_radius;
    let corners = Corners::all(px(radius));
    if order.iter().any(|s| s.color[3] < 1.) {
        paint_checker(window, t, b, t.space.md, corners);
    }
    let mask = ContentMask {
        bounds: b,
        shape: b,
        corner_radii: corners,
        ..ContentMask::default()
    };
    window.with_content_mask(Some(mask), |window| {
        let scale = window.scale_factor();
        for pair in breaks(&order, ramp.blend).windows(2) {
            // Whole device pixels, so neighbours neither gap nor overlap.
            let x = |v: f64| {
                px((f32::from(b.left() + b.size.width * v as f32) * scale).round() / scale)
            };
            let part =
                Bounds::from_corners(point(x(pair[0]), b.top()), point(x(pair[1]), b.bottom()));
            if part.size.width <= px(0.) {
                continue;
            }
            // Just inside the piece: two stops together change colour at once.
            let inset = (pair[1] - pair[0]) * 1e-3;
            let ink = |v: f64| colour(ramp::sample(&order, v, ramp.blend), alpha);
            window.paint_quad(PaintQuad::new(part).background(linear_gradient(
                90.,
                linear_color_stop(ink(pair[0] + inset), 0.),
                linear_color_stop(ink(pair[1] - inset), 1.),
            )));
        }
    });
    window.paint_quad(
        PaintQuad::new(b)
            .corner_radii(corners)
            .background(gpui::transparent_black())
            .border_widths(px(t.metrics.border))
            .border_color(pm_shell::kit::ink(t.colors.separator, alpha)),
    );
    let picked = held.map_or(ramp.picked, |h| h.index);
    let picked = (!held.is_some_and(|h| h.leaving)).then_some(picked);
    // The picked stop last, over any it stands on.
    let all = (0..stops.len()).filter(|i| Some(*i) != picked);
    for i in all.chain(picked.filter(|i| *i < stops.len())) {
        let centre = point(
            b.left() + b.size.width * stops[i].position as f32,
            b.bottom() + px(STOP / 2. - OVERLAP),
        );
        // Corners concentric: the colour, its ring, the picked one's ring.
        let inner = t.radius.xs.min(2.5);
        let mut quad = |side: f32, radius: f32, ink: Rgba| {
            let half = px(side / 2.);
            let b = Bounds::new(centre - point(half, half), size(px(side), px(side)));
            window.paint_quad(PaintQuad::new(b).corner_radii(px(radius)).background(ink));
        };
        if Some(i) == picked && !look.disabled {
            quad(
                STOP + RING * 2.,
                t.radius.around(inner, RING * 2.),
                rgb(t.colors.accent),
            );
        } else {
            // An edge that keeps the white ring visible on a light panel.
            quad(
                STOP + 1.,
                t.radius.around(inner, RING) + 0.5,
                rgba(0x00000055),
            );
        }
        quad(
            STOP,
            t.radius.around(inner, RING),
            pm_shell::kit::ink(0xffffff, 1.),
        );
        quad(STOP - RING * 2., inner, rgb(0x888888));
        quad(STOP - RING * 2., inner, colour(stops[i].color, 1.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tokens() -> Tokens {
        Tokens::new(pm_design::Scheme::Dark, Default::default())
    }
    fn two() -> Ramp {
        let stop = |position, v| Stop {
            position,
            color: [v, v, v, 1.],
        };
        Ramp {
            stops: vec![stop(0., 0.), stop(1., 1.)],
            blend: Blend::Rgb,
            picked: 0,
        }
    }
    /// 100 points of ramp from x 7.5.
    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(115.), px(height(&tokens()))))
    }
    #[test]
    fn a_press_takes_the_stop_there_or_places_one_in_the_colour_it_lands_on() {
        let t = tokens();
        let (held, new) = Held::press(&two(), bounds(), point(px(10.), px(20.)), &t).unwrap();
        assert_eq!((held.index, new, held.live.len()), (0, false, 2));
        let (held, new) = Held::press(&two(), bounds(), point(px(57.5), px(5.)), &t).unwrap();
        assert_eq!((held.index, new, held.live.len()), (1, true, 3));
        assert_eq!(
            (held.live[1].position, held.live[1].color),
            (0.5, [0.5, 0.5, 0.5, 1.])
        );
        // Of two stops together, the picked one.
        let mut ramp = two();
        ramp.stops[1].position = 0.;
        for picked in [0, 1] {
            ramp.picked = picked;
            let at = point(px(7.5), px(20.));
            assert_eq!(
                Held::press(&ramp, bounds(), at, &t).unwrap().0.index,
                picked
            );
        }
        ramp.stops = vec![ramp.stops[0].clone(); MAX_STOPS];
        assert!(
            Held::press(&ramp, bounds(), point(px(80.), px(5.)), &t).is_none(),
            "full"
        );
    }
    #[test]
    fn a_stop_drags_passes_others_snaps_and_leaves_down_to_two() {
        let t = tokens();
        let (mut held, _) = Held::press(&two(), bounds(), point(px(57.5), px(5.)), &t).unwrap();
        let mut to = |x: f32, y: f32, snap: bool, fine: bool| {
            held.drag(bounds(), point(px(x), px(y)), snap, fine, &t);
            (
                held.leaving,
                held.live.len(),
                held.live.get(1).map(|s| s.position),
            )
        };
        assert_eq!(to(67.5, 5., false, false), (false, 3, Some(0.6)));
        assert_eq!(to(67.5, 5., false, true), (false, 3, Some(0.51)));
        assert_eq!(to(69., 5., true, false), (false, 3, Some(0.6)));
        assert_eq!(to(900., 5., false, false), (false, 3, Some(1.)));
        assert_eq!(to(67.5, 200., false, false).0, true);
        assert_eq!(
            to(67.5, 5., false, false),
            (false, 3, Some(0.6)),
            "back on the ramp"
        );
        let (mut held, _) = Held::press(&two(), bounds(), point(px(7.5), px(20.)), &t).unwrap();
        held.drag(bounds(), point(px(7.5), px(200.)), false, false, &t);
        assert!(!held.leaving, "a ramp keeps two");
    }
    #[test]
    fn the_drawing_breaks_at_every_stop() {
        let mut ramp = two();
        ramp.stops[1].position = 0.4;
        for blend in [Blend::Perceptual, Blend::Rgb, Blend::Smooth, Blend::Steps] {
            let at = breaks(&ramp.stops, blend);
            assert_eq!((at[0], *at.last().unwrap()), (0., 1.));
            assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?}");
            assert!(at.iter().any(|v| (v - 0.4).abs() < 1e-9), "{at:?}");
        }
        // Steps changes colour halfway.
        assert!(
            breaks(&ramp.stops, Blend::Steps)
                .iter()
                .any(|v| (v - 0.2).abs() < 1e-9)
        );
    }
}
