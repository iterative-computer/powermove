//! Powermove P-FLAT-OPACITY: opacity groups drawn without a target of their
//! own.
//!
//! An isolated group costs three passes over the whole window (clear and
//! store the group, composite it, load its parent again). A group with only
//! an opacity whose primitives do not cover one another looks the same when
//! each primitive carries that opacity itself, so it is drawn in place. One
//! at zero (controls shown on hover) is not drawn at all.
use super::{
    DrawOrder, MonochromeSprite, Path, PolychromeSprite, Quad, QuadPaint, Scene, SceneHsla, Shadow,
    Underline,
};
use crate::{Background, BackgroundTag, Bounds, ScaledPixels};
use smallvec::SmallVec;
use std::ops::Range;

/// A group of more primitives than this keeps its target: comparing every
/// pair would cost more than it saves.
const MAX_PRIMITIVES: usize = 64;
/// How far two glyphs' or icons' boxes may reach into each other, in device
/// pixels: their edges hold only antialiasing, which the shared opacity
/// changes by less than is visible.
const GLYPH_EDGE: f32 = 2.;

impl SceneHsla {
    fn fade(&mut self, opacity: f32) {
        self.a *= opacity;
    }
}
impl QuadPaint {
    fn fade(&mut self, opacity: f32) {
        for stop in &mut self.colors {
            stop.color.fade(opacity);
        }
    }
    fn is_clear(&self) -> bool {
        self.colors[0].color.a == 0.
            && (self.tag_and_color_space & 3 != BackgroundTag::LinearGradient as u32
                || self.colors[1].color.a == 0.)
    }
}
impl Background {
    fn fade(&mut self, opacity: f32) {
        self.solid.fade(opacity);
        for stop in &mut self.colors {
            stop.color.fade(opacity);
        }
    }
}
impl Quad {
    /// Its border is drawn over its background: fading each would show the
    /// background through the border.
    fn is_one_layer(&self) -> bool {
        let widths = &self.border_widths;
        self.background.is_clear()
            || self.border_color.is_clear()
            || [widths.top, widths.right, widths.bottom, widths.left]
                .iter()
                .all(|width| width.0 <= 0.)
    }
}

/// `PM_FLAT_OPACITY=0` gives every group a target again (a measurement).
fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PM_FLAT_OPACITY").is_none_or(|v| v != "0"))
}

/// The primitives of one kind drawn after `start` and before `end`.
fn within<T>(
    sorted: &[T],
    order: impl Fn(&T) -> DrawOrder,
    start: DrawOrder,
    end: DrawOrder,
) -> Range<usize> {
    let from = sorted.partition_point(|p| order(p) <= start);
    let to = sorted.partition_point(|p| order(p) < end);
    from..to.max(from)
}

type Drawn = SmallVec<[(Bounds<ScaledPixels>, bool); 16]>;

/// Whether no two of these cover one another. The flag is for glyphs and
/// icons, whose boxes may touch by [`GLYPH_EDGE`].
fn apart(drawn: &Drawn) -> bool {
    drawn.iter().enumerate().all(|(index, (a, a_glyph))| {
        drawn[index + 1..].iter().all(|(b, b_glyph)| {
            let shared = a.intersect(b);
            let reach = shared.size.width.0.min(shared.size.height.0);
            reach <= if *a_glyph && *b_glyph { GLYPH_EDGE } else { 0. }
        })
    })
}

impl Scene {
    /// Draws the groups that need no target of their own in place: their
    /// primitives take the group's opacity, and the group's markers are
    /// `flat` (the plan passes over them). Runs on the sorted primitives; the
    /// recorded operations, which later frames replay, keep the group.
    pub(super) fn flatten_opacity_groups(&mut self) {
        self.flat_boundaries.clear();
        self.flat_boundaries.resize(self.filter_boundaries.len(), false);
        if !enabled() {
            return;
        }
        // The open groups, and whether one inside kept its target.
        let mut open = SmallVec::<[(usize, bool); 8]>::new();
        for index in 0..self.filter_boundaries.len() {
            if self.filter_boundaries[index].is_start {
                open.push((index, false));
                continue;
            }
            let Some((start, holds_group)) = open.pop() else {
                continue;
            };
            if !holds_group && self.flatten(start, index) {
                self.flat_boundaries[start] = true;
                self.flat_boundaries[index] = true;
            } else if let Some((_, holds_group)) = open.last_mut() {
                *holds_group = true;
            }
        }
    }

    fn flatten(&mut self, start: usize, end: usize) -> bool {
        let group = &self.filter_boundaries[start];
        if !group.filters.is_empty() {
            return false;
        }
        let shaped = group.corner_radii != Default::default()
            || group.content_mask.corner_radii != Default::default()
            || group.content_mask.fade_out != Default::default();
        // A scroll layer's replay clips the group to its scroller.
        let clip = group.bounds.intersect(&group.content_mask.bounds);
        let (opacity, from, to) = (group.opacity, group.order, self.filter_boundaries[end].order);
        macro_rules! range {
            ($list:ident) => {
                within(&self.$list, |p| p.order, from, to)
            };
        }
        // Video and blurred backdrops take no opacity of their own.
        if !range!(surfaces).is_empty()
            || !range!(backdrop_filters).is_empty()
            || !range!(subpixel_sprites).is_empty()
        {
            return false;
        }
        let shadows = range!(shadows);
        let quads = range!(quads);
        let paths = range!(paths);
        let underlines = range!(underlines);
        let glyphs = range!(monochrome_sprites);
        let images = range!(polychrome_sprites);
        if opacity <= 0. {
            self.shadows.drain(shadows);
            self.quads.drain(quads);
            self.paths.drain(paths);
            self.underlines.drain(underlines);
            self.monochrome_sprites.drain(glyphs);
            self.polychrome_sprites.drain(images);
            return true;
        }
        let count = shadows.len()
            + quads.len()
            + paths.len()
            + underlines.len()
            + glyphs.len()
            + images.len();
        if shaped || count > MAX_PRIMITIVES || !self.quads[quads.clone()].iter().all(|quad| quad.is_one_layer() && !quad.erases())
        {
            return false;
        }
        let mut drawn = Drawn::new();
        macro_rules! add {
            ($list:ident, $range:expr, $glyph:expr) => {
                drawn.extend(self.$list[$range.clone()].iter().map(|p| {
                    (p.bounds.intersect(&p.content_mask.bounds), $glyph)
                }))
            };
        }
        add!(shadows, shadows, false);
        add!(quads, quads, false);
        add!(paths, paths, false);
        add!(underlines, underlines, false);
        add!(monochrome_sprites, glyphs, true);
        add!(polychrome_sprites, images, false);
        if !drawn.iter().all(|(bounds, _)| bounds.intersect(&clip) == *bounds) || !apart(&drawn) {
            return false;
        }
        for Shadow { color, .. } in &mut self.shadows[shadows] {
            color.fade(opacity);
        }
        for Quad { background, border_color, .. } in &mut self.quads[quads] {
            background.fade(opacity);
            border_color.fade(opacity);
        }
        for Path { color, .. } in &mut self.paths[paths] {
            color.fade(opacity);
        }
        for Underline { color, .. } in &mut self.underlines[underlines] {
            color.fade(opacity);
        }
        for MonochromeSprite { color, .. } in &mut self.monochrome_sprites[glyphs] {
            color.fade(opacity);
        }
        for PolychromeSprite { opacity: own, .. } in &mut self.polychrome_sprites[images] {
            *own *= opacity;
        }
        // Finished again, the scene must not fade them twice.
        self.filter_boundaries[start].opacity = 1.;
        self.filter_boundaries[end].opacity = 1.;
        true
    }
}
