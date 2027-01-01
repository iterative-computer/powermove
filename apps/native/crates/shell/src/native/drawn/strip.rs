//! One track of the timeline with a layer on it, painted in its own material
//! (`pm_design::Strip`) as the timeline paints it: what a change of time or
//! sound is shown by, where a version is looked at.
use crate::{kit::{self, ink}, native::version_rows::Strip};
use gpui::{prelude::*, *};
use pm_design::{StripState, Tokens};
use std::sync::Arc;

/// Of a sound's shape, to a point.
const COLUMNS: f32 = 2.;

/// Where `other` runs and `strip` doesn't.
fn beside([from, to]: [f64; 2], strip: Option<[f64; 2]>) -> Vec<[f64; 2]> {
    let Some([start, end]) = strip.filter(|[start, end]| *start < to && *end > from) else {
        return vec![[from, to]];
    };
    [[from, start], [end, to]].into_iter().filter(|[from, to]| to - from > 1e-6).collect()
}
fn ramp((top, there): (u32, f32), (foot, then): (u32, f32)) -> Background {
    linear_gradient(180., linear_color_stop(ink(top, there), 0.), linear_color_stop(ink(foot, then), 1.))
}
/// `strip` on a track of `size`, over where `other` has it: only there it is
/// what goes away, or comes. `film` are its frames as they are read.
pub(super) fn lane(strip: Option<Strip>, other: Option<Strip>, film: Vec<Option<Arc<RenderImage>>>, size: [f32; 2], t: &Tokens) -> Div {
    let t = t.clone();
    let name = strip.as_ref().filter(|strip| strip.wave.is_none()).and_then(|strip| name(strip, size, &t));
    div().relative().flex_none().w(px(size[0])).h(px(size[1])).overflow_hidden()
        .child(canvas(|_, _, _| (), move |bounds, _, window, _| {
            for other in &other {
                for part in beside(other.runs, strip.as_ref().map(|strip| strip.runs)) {
                    let part = span(part, bounds, &t);
                    // A frame or two is no more than the edge of the clip.
                    if part.size.width >= px(6.) {
                        gone(other.fill, part, &t, window);
                    }
                }
            }
            if let Some(strip) = &strip {
                paint(strip, &film, span(strip.runs, bounds, &t), bounds, &t, window);
            }
        }).absolute().inset_0())
        .children(name)
}
/// The strip's box from `from` to `to`: its corners lie outside where it goes
/// on past an end.
fn span([from, to]: [f64; 2], lane: Bounds<Pixels>, t: &Tokens) -> Bounds<Pixels> {
    let (w, h) = (f32::from(lane.size.width), lane.size.height);
    let (gap, past) = (t.strip_gap(), 2. * t.strip_radius(h.into()));
    let left = (from as f32 * w + gap / 2.).max(-past);
    let right = (to as f32 * w - gap / 2.).min(w + past);
    Bounds::new(lane.origin + point(px(left), px(0.)), size(px((right - left).max(4.)), h))
}
fn radius(on: Bounds<Pixels>, t: &Tokens) -> Pixels {
    px(t.strip_radius(on.size.height.into())).min(on.size.width / 2.)
}
/// Its name where the timeline has it: in the middle, or over the frames of a
/// video.
fn name(strip: &Strip, [w, h]: [f32; 2], t: &Tokens) -> Option<Div> {
    let on = span(strip.runs, Bounds::new(Point::default(), size(px(w), px(h))), t);
    let material = t.strip(strip.fill, if strip.muted { StripState::Disabled } else { StripState::Rest });
    let grip = t.trim_grip();
    let lead = grip.inset + grip.width + t.space.xs;
    let from = f32::from(on.left()).max(0.) + lead;
    let to = f32::from(on.right()).min(w) - lead;
    let band = if strip.film.is_empty() { h } else { t.typography.body + 6. };
    (to - from > lead).then(|| {
        div().absolute().left(px(from)).top_0().w(px(to - from)).h(px(band)).flex().items_center().child(
            div().w_full().whitespace_nowrap().text_fade(px(14.)).text_size(px(t.typography.body)).font_weight(FontWeight(t.strip_name_weight() as f32))
                .text_color(rgb(material.foreground)).child(strip.name.clone()),
        )
    })
}
/// Where only the other version has it.
fn gone(fill: u32, on: Bounds<Pixels>, t: &Tokens, window: &mut Window) {
    let material = t.strip(fill, StripState::Rest);
    window.paint_quad(
        PaintQuad::new(on)
            .corner_radii(radius(on, t))
            .background(ink(material.bottom, 0.16))
            .border_widths(px(1.))
            .border_color(ink(material.ring.0, 0.7))
            .border_style(BorderStyle::Dashed),
    );
}
/// `draw` within `bounds`, and within `shape` with its corners.
fn within(bounds: Bounds<Pixels>, shape: Bounds<Pixels>, radius: Pixels, window: &mut Window, draw: impl FnOnce(&mut Window)) {
    let mask = ContentMask { bounds, shape, corner_radii: Corners::all(radius), ..Default::default() };
    window.with_content_mask(Some(mask), draw);
}
fn paint(strip: &Strip, film: &[Option<Arc<RenderImage>>], on: Bounds<Pixels>, lane: Bounds<Pixels>, t: &Tokens, window: &mut Window) {
    let state = if strip.muted && strip.wave.is_none() { StripState::Disabled } else { StripState::Rest };
    let material = t.strip(strip.fill, state);
    let (round, high, border) = (radius(on, t), f32::from(on.size.height), t.metrics.border);
    window.paint_quad(PaintQuad::new(on).background(ramp((material.top, material.opacity), (material.bottom, material.opacity))).corner_radii(round));
    let inside = on.inset(px(2. * border));
    let top = t.typography.body + 6.;
    for (([from, to], _), image) in strip.film.iter().zip(film) {
        let Some(image) = image else { continue };
        let (w, origin) = (f32::from(lane.size.width), lane.origin);
        let (x, wide) = (*from as f32 * w, (*to - *from) as f32 * w);
        let place = Bounds::new(origin + point(px(x), px(top)), size(px(wide), px(high - top - 2. * border)));
        // It fills its place, cut at both sides alike.
        let own = image.size(0);
        let across = f32::from(place.size.height) * own.width.0 as f32 / (own.height.0 as f32).max(1.);
        let to = Bounds::new(place.origin + point(px((wide - across) / 2.), px(0.)), size(px(across), place.size.height));
        within(place.intersect(&inside), inside, (round - px(2. * border)).max(px(0.)), window, |window| {
            let _ = window.paint_image(to, to, Corners::default(), 0., image.clone(), 0, false);
        });
    }
    within(on, on, round, window, |window| {
        if let Some(sides) = &strip.wave {
            wave(sides, on, lane, material.ring_width, if strip.muted { 0.4 } else { 1. }, material.wave, window);
        }
        // Light pooled at the foot.
        if material.glow.1 > 0. {
            let pool = high * pm_design::GLOW_REACH;
            let foot = Bounds::new(on.origin + point(px(0.), px(high - pool)), size(on.size.width, px(pool)));
            window.paint_quad(PaintQuad::new(foot).background(ramp((material.glow.0, 0.), material.glow)));
        }
    });
    crate::grade::rim(on, round, px(material.ring_width), material.ring, material.light, window);
    if let Some(level) = strip.level {
        let inside = 2. * border;
        let y = inside + (1. - level as f32) * (high - 2. * inside);
        let line = Bounds::new(on.origin + point(px(inside), px(y - 0.5)), size((on.size.width - px(2. * inside)).max(px(0.)), px(1.)));
        window.paint_quad(PaintQuad::new(line).background(ink(material.level.0, material.level.1)));
    }
}
/// Its sound, standing on the strip's floor.
fn wave(sides: &[Vec<f32>], on: Bounds<Pixels>, lane: Bounds<Pixels>, rim: f32, strength: f32, (tone, alpha): (u32, f32), window: &mut Window) {
    let there = |share: f32| kit::ink(tone, alpha * strength * share);
    let (from, to) = (on.left().max(lane.left()), on.right().min(lane.right()));
    let wide = (to - from).max(px(0.));
    let high = f32::from(on.size.height);
    if sides.iter().all(Vec::is_empty) {
        let middle = Bounds::new(point(from, on.top() + px((high / 2.).floor())), size(wide, px(1.)));
        return window.paint_quad(PaintQuad::new(middle).background(there(1.)));
    }
    let each = (high - 2. * rim) / sides.len().max(1) as f32;
    for (n, heights) in sides.iter().enumerate() {
        let floor = on.top() + px(rim + (n + 1) as f32 * each);
        // A haze along the floor, then the shape over it.
        window.paint_quad(PaintQuad::new(Bounds::new(point(from, floor - px(0.9)), size(wide, px(0.9)))).background(there(0.55)));
        let mut shape = PathBuilder::fill();
        shape.move_to(point(from, floor));
        for (n, height) in heights.iter().enumerate() {
            shape.line_to(point(from + px(n as f32 / COLUMNS), floor - px(*height * each)));
        }
        shape.line_to(point(from + px(heights.len().saturating_sub(1) as f32 / COLUMNS), floor));
        shape.close();
        if let Ok(shape) = shape.build() {
            window.paint_path(shape, there(0.9));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_goes_away_or_comes_is_where_only_the_other_version_runs() {
        use super::beside;
        assert_eq!(beside([0., 1.], Some([0., 0.8])), [[0.8, 1.]], "cut from the end");
        assert_eq!(beside([0.1, 0.4], Some([0.5, 0.8])), [[0.1, 0.4]], "moved clear of it");
        assert_eq!(beside([0.1, 0.9], Some([0.3, 0.5])), [[0.1, 0.3], [0.5, 0.9]]);
        assert!(beside([0.2, 0.5], Some([0., 0.8])).is_empty(), "it was longer");
        assert_eq!(beside([0.2, 0.5], None), [[0.2, 0.5]], "it is new");
    }
}
