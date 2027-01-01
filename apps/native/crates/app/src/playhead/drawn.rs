//! The playhead, skimmer, times and meters painted by GPUI, over the panels.
use super::*;
use gpui::{
    App, Bounds, BoxShadow, ColorExt as _, Corners, FontWeight, Hsla, PaintQuad, PathBuilder,
    Pixels, Point, TextAlign, TextRun, Window, WindowTextSystem, font, point, px, rgb, rgb_to_hsla,
    size,
};
use pm_services::surface_backing::mixer;
use std::time::Instant;

fn ink(hex: u32, alpha: f32) -> Hsla {
    rgb_to_hsla(rgb(hex)).opacity(alpha)
}
fn at(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Bounds::new(
        point(px(x as f32), px(y as f32)),
        size(px(w as f32), px(h as f32)),
    )
}
fn fill(rect: Rect, colour: Hsla, window: &mut Window) {
    window.paint_quad(PaintQuad::new(rect).background(colour));
}
/// A line of figures of one width, so that a running time stands still.
pub(crate) fn figures(
    text: &str,
    size: f32,
    weight: f32,
    colour: Hsla,
    system: &WindowTextSystem,
) -> gpui::ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: gpui::Font {
            features: pm_shell::text::figures(),
            weight: FontWeight(weight),
            ..font(pm_design::TEXT_FONT)
        },
        color: colour,
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    system.shape_line(text.to_owned().into(), px(size), &[run])
}
/// Paints `line` in a line box `tall` whose top left corner is `origin`.
pub(crate) fn write(
    line: &gpui::ShapedLine,
    origin: Point<Pixels>,
    tall: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let _ = line.paint(origin, px(tall), TextAlign::Left, None, window, cx);
}

/// The line and its pin for a head at `x` in a timeline whose top is `top`,
/// `tall` down to the foot of its tracks: where the paused geometry has
/// them. The line is whole pixels wide and on them, and the pin comes along.
pub(crate) fn head(
    p: &pm_design::Playhead,
    x: f64,
    top: f64,
    ruler: f64,
    tall: f64,
    scale: f64,
) -> (Rect, Rect) {
    let (pin, line) = p.geometry(x, ruler, tall);
    let wide = (line[2] * scale).round().max(1.) / scale;
    let left = ((x - wide / 2.) * scale).round() / scale;
    let moved = left + wide / 2. - x;
    (
        at(left, top + line[1], wide, line[3]),
        at(pin[0] + moved, top + pin[1], pin[2], pin[3]),
    )
}
pub(crate) fn paint_head((line, pin): (Rect, Rect), t: &pm_design::Tokens, window: &mut Window) {
    let p = t.playhead();
    let accent = ink(p.color, 1.);
    window.paint_drop_shadows(
        line,
        Corners::default(),
        0.,
        &[BoxShadow {
            color: ink(p.halo.0, p.halo.1).into(),
            offset: Point::default(),
            blur_radius: px(t.metrics.border),
            spread_radius: px(0.),
            inset: false,
        }],
    );
    fill(line, accent, window);
    // v1's pin: a flat top, straight sides down to its shoulders, then a
    // point at the bottom centre.
    let shoulder = pin.bottom() - pin.size.height * (5. / 11.);
    let mut path = PathBuilder::fill();
    path.add_polygon(
        &[
            pin.origin,
            pin.top_right(),
            point(pin.right(), shoulder),
            point(pin.center().x, pin.bottom()),
            point(pin.left(), shoulder),
        ],
        true,
    );
    if let Ok(path) = path.build() {
        window.paint_path(path, accent);
    }
}
/// The easing popup's own needle.
pub(crate) fn paint_needle(line: Rect, t: &pm_design::Tokens, window: &mut Window) {
    fill(line, ink(t.colors.accent, 1.), window);
}
/// The Value Graph's readouts on the head (v1 drawGraphTime): a 6 pt dot on
/// each curve in its ink and its value right of the head, in the smallest
/// type.
pub(crate) fn paint_marks(
    marks: &[pm_panel_timeline::graph_render::Mark],
    t: &pm_design::Tokens,
    window: &mut Window,
    cx: &mut App,
) {
    let size = t.typography.minimum;
    let tall = (size * t.typography.dense_leading).ceil();
    for m in marks {
        let colour = ink(m.color, 1.);
        window.paint_quad(
            PaintQuad::new(at(m.x - 3., m.y - 3., 6., 6.))
                .corner_radii(px(3.))
                .background(colour),
        );
        if let Some(baseline) = m.label {
            let line = figures(&m.text, size, 500., colour, window.text_system());
            let top = baseline - f64::from(size);
            write(
                &line,
                point(px(m.x as f32 + 7.), px(top as f32)),
                tall,
                window,
                cx,
            );
        }
    }
}
/// The timeline's skimmer at `x`, over a timeline body from `top` to
/// `bottom`: a hairline of text ink down the ruler and tracks and its
/// timecode in a chip on the ruler, right of it.
pub(crate) fn paint_skimmer(
    x: f64,
    (top, bottom): (f64, f64),
    code: &str,
    t: &pm_design::Tokens,
    window: &mut Window,
    cx: &mut App,
) {
    let (border, size) = (f64::from(t.metrics.border), t.typography.minimum);
    fill(
        at(x - border / 2., top, border, (bottom - top).max(0.)),
        ink(t.colors.text, 0.6),
        window,
    );
    let line = figures(
        code,
        size,
        400.,
        ink(t.colors.text, 1.),
        window.text_system(),
    );
    let width = f64::from(f32::from(line.width()).ceil());
    // The text's line, half a gap each side, a hairline border.
    let tall = f64::from((size * 1.618).round());
    let gap = f64::from(t.metrics.gap);
    let chip = at(
        x + 2. * border,
        top + border,
        width + gap + 2. * border,
        tall + 2. * border,
    );
    window.paint_quad(
        PaintQuad::new(chip)
            .corner_radii(px(t.metrics.control_radius))
            .background(ink(t.colors.floating, 1.))
            .border_widths(px(t.metrics.border))
            .border_color(ink(t.colors.separator, 1.)),
    );
    let inside = point(px((border + gap / 2.) as f32), px(border as f32));
    write(&line, chip.origin + inside, tall as f32, window, cx);
}

/// The timeline header's stereo master level meter: its panel (92×14 pt) is
/// the timeline's, the levels in it are drawn with the playhead.
#[derive(Default)]
pub(crate) struct AudioMeter {
    meters: [mixer::Meter; 2],
    sampled: Option<Instant>,
    reset_gen: u64,
    lit: bool,
}
impl AudioMeter {
    /// Takes the newest `peaks`; whether it still falls and wants the next
    /// frame too.
    pub fn step(&mut self, peaks: Option<[f64; 2]>, playing: bool, reset_gen: u64) -> bool {
        if self.reset_gen != reset_gen {
            self.reset_gen = reset_gen;
            for m in &mut self.meters {
                m.clear_clip();
            }
        }
        let now = Instant::now();
        let dt = self
            .sampled
            .replace(now)
            .map_or(0., |at| now.duration_since(at).as_secs_f64().min(0.25));
        let peaks = peaks.filter(|p| playing || p[0].abs() > 0. || p[1].abs() > 0.);
        for (i, meter) in self.meters.iter_mut().enumerate() {
            if let Some(p) = peaks {
                let _ = meter.step(p[i], 0., dt);
            } else {
                meter.peak_db = -120.;
                let _ = meter.step(0., 0., dt);
            }
        }
        let falls = self
            .meters
            .iter()
            .any(|m| m.peak_db > -60. || m.hold_db > -60.);
        self.lit = playing || falls || self.meters.iter().any(|m| m.clipped);
        falls
    }
    /// `origin`: the panel's top left corner.
    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window) {
        if !self.lit {
            return;
        }
        let bar = |x: f64, y: f64, w: f64, colour: u32, window: &mut Window| {
            if w > 0. {
                fill(at(x, y, w, 3.) + origin, ink(colour, 1.), window);
            }
        };
        for (meter, y) in self.meters.iter().zip([3., 8.]) {
            for (lo, hi, colour) in [
                (-60., -12., 0x51b477),
                (-12., -3., 0xe2bb52),
                (-3., 0., 0xdf625c),
            ] {
                let end = meter.peak_db.clamp(lo, hi);
                bar(4. + (lo + 60.) * 1.2, y, (end - lo) * 1.2, colour, window);
            }
            if meter.hold_db > -60. {
                bar(
                    4. + (meter.hold_db.clamp(-60., 0.) + 60.) * 1.2,
                    y,
                    1.,
                    0xffffff,
                    window,
                );
            }
            bar(
                80.,
                y,
                5.,
                if meter.clipped { 0xdf625c } else { 0x454545 },
                window,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At any scale the line covers whole pixels, less than one from where
    /// the head is, and stands in the middle of its pin.
    #[test]
    fn the_head_stands_on_whole_pixels_with_its_pin() {
        let p = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()).playhead();
        for scale in [1., 1.25, 1.5, 2.] {
            for step in 0..200 {
                let x = 300. + f64::from(step) * 0.137;
                let (line, pin) = head(&p, x, 40., 28., 400., scale);
                for edge in [line.left(), line.right()] {
                    let pixels = f64::from(f32::from(edge)) * scale;
                    assert!(
                        (pixels - pixels.round()).abs() < 1e-3,
                        "{pixels} at {scale}"
                    );
                }
                let middle = f64::from(f32::from(line.center().x));
                assert!(
                    (middle - x).abs() * scale <= 0.75,
                    "{middle} for {x} at {scale}"
                );
                assert!((line.center().x - pin.center().x).abs() < px(1e-3));
            }
        }
    }
}
