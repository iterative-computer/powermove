//! Text layer geometry: the raster box, anchor, and selection bounds today's
//! renderer derives from Canvas2D measurements (`legacy/gl/raster.ts`
//! `textGeometry`, `textRasterGeometry`, `rasterAnimatedText`, and the font
//! anchor adjustment in `PM.raster`).
//!
//! Measurements come from a [`TextMeasure`]: the wrapped lines with their
//! `measureText` widths and ink boxes (Blink's `actualBoundingBox*`), plain
//! advance widths, and the glyph layout. [`crate::text_measure`] implements
//! it over `pm-text`'s level 1 layout.

use pm_model::{JsString, Node};
use pm_text::compat::{GlyphLayout, TextContent};

use crate::anchor::{BoundsValues, font_anchor_offset};
use crate::evaluator::Content;
use crate::js_sem::{JsResult, JsValue};
use crate::node;
use crate::scope::{Scope, clamp, js_max, js_min};
use crate::space3d::Rect;
use crate::text_anim::TextAnimation;

/// One wrapped line as the canvas measures it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MeasuredLine {
    pub text: String,
    /// `measureText(line).width`.
    pub width: f64,
    /// The union of the line's glyph ink boxes (`x0`, `y0`, `x1`, `y1`, y
    /// down), relative to the line's pen origin on the baseline: Blink's
    /// `glyph_bounds`. An empty union is `[0, 0, 0, 0]`. Color glyphs
    /// contribute the area they are drawn in (TEXT-INK-1).
    pub ink: [f64; 4],
    /// The same union as Canvas measured it, the box typography anchoring
    /// measures so recorded anchors keep today's placement. It differs from
    /// `ink` only where a color glyph's metrics are not its drawn area.
    pub anchor_ink: [f64; 4],
}

/// The text measurements geometry depends on.
pub trait TextMeasure {
    /// Geometry needs outlines; shaping and caret answers do not. Mirrors
    /// use this to request whole faces only for ink-dependent queries.
    fn require_ink(&mut self) {}
    /// Level 2 shaping over the same resolved font bytes on every host.
    /// A host without this service fails by name; it never substitutes the
    /// level 1 layout for native-only text.
    fn level2(
        &mut self,
        _d: &TextContent,
        _spans: &[pm_text::level2::StyleSpan],
    ) -> Result<crate::text_level2::Shaped, String> {
        Err("level 2 text measurement is unavailable".into())
    }
    /// A level 2 glyph box, shared by resting and posed geometry.
    fn level2_ink(
        &mut self,
        data: &pm_text::font::FontBytes,
        run: &pm_text::level2::Run,
        glyph: u32,
    ) -> Option<[f64; 4]> {
        crate::text_measure::level2_ink(data, run, glyph)
    }
    /// `textLines(d, meas, lh)` with each line's width and ink, measured with
    /// `font = fontStr(d)` and `letterSpacing = d.tracking px`.
    fn measure_lines(&mut self, d: &TextContent) -> Vec<MeasuredLine>;
    /// `measureText(text).width` on a fresh context: `font = fontStr(d)` and
    /// no letter spacing.
    fn plain_width(&mut self, d: &TextContent, text: &str) -> f64;
    /// `PM.textLayout` (`glyphLayout` on the layer's context).
    fn glyph_layout(&mut self, d: &TextContent) -> GlyphLayout;
    /// `measureText(text).width` with `font = fontStr(d)` and
    /// `letterSpacing = d.tracking px` (the captions measuring canvas).
    fn spaced_width(&mut self, d: &TextContent, text: &str) -> f64;
}

/// Selection bounds with their size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub w: f64,
    pub h: f64,
}

impl Selection {
    pub fn rect(&self) -> Rect {
        Rect {
            x0: self.x0,
            y0: self.y0,
            x1: self.x1,
            y1: self.y1,
        }
    }

    fn shifted(&self, dx: f64, dy: f64) -> Selection {
        Selection {
            x0: self.x0 + dx,
            x1: self.x1 + dx,
            y0: self.y0 + dy,
            y1: self.y1 + dy,
            w: self.w,
            h: self.h,
        }
    }
}

/// `textGeometry(d)` (without the raster density).
#[derive(Clone, Debug, PartialEq)]
pub struct TextGeometry {
    /// Raster box size in layer pixels (padding included).
    pub w: f64,
    pub h: f64,
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub selection: Selection,
    /// `selection` from each line's `anchor_ink`: the typography anchoring box.
    pub anchor_box: Selection,
    pub lines: Vec<String>,
    pub line_height: f64,
    pub size: f64,
    pub pad: f64,
    /// The alignment x of every line.
    pub x: f64,
}

impl TextGeometry {
    /// `textRasterGeometry(d, scale)`'s density: `min(scale, 8192 / w, 8192 / h)`.
    pub fn density(&self, scale: f64) -> f64 {
        js_min(js_min(scale, 8192.0 / self.w), 8192.0 / self.h)
    }
}

/// What `PM.raster(L, 1, T)` reports for a text layer's placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRaster {
    pub w: f64,
    pub h: f64,
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub selection: Selection,
    /// The box typography anchoring measures (`fontAnchorBounds` records
    /// it): `selection` except where color-glyph metrics differ from the
    /// drawn ink.
    pub anchor_box: Selection,
}

/// What `rasterAnimatedText` paints: posed glyphs (range-font advances
/// applied) with their baselines, and the canvas box `[x0, x1] × [y0, y1]`
/// in layer pixels (the canvas spans `max(1, x1 − x0)` × `max(1, y1 − y0)`).
#[derive(Clone, Debug, PartialEq)]
pub struct AnimatedRaster {
    pub glyphs: Vec<crate::text_anim::PosedGlyph>,
    /// `unit.y + d.size × 0.82` per glyph.
    pub baselines: Vec<f64>,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    /// The box of the letters alone, without their outline.
    pub letters: [f64; 4],
}

/// The `TextContent` the layout reads from resolved content.
pub fn text_content(d: &Content) -> TextContent {
    let mut map = serde_json::Map::new();
    for (k, v) in d {
        if let Some(j) = v.to_json() {
            map.insert(k.to_string_lossy(), value_to_serde(&j));
        }
    }
    TextContent::from_json(&serde_json::Value::Object(map))
}

fn value_to_serde(v: &pm_model::Value) -> serde_json::Value {
    use pm_model::Value as V;
    match v {
        V::Null => serde_json::Value::Null,
        V::Bool(b) => serde_json::Value::Bool(*b),
        V::Number(n) => serde_json::Number::from_f64(*n)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        V::String(s) => serde_json::Value::String(s.to_string_lossy()),
        V::Array(a) => serde_json::Value::Array(a.iter().map(value_to_serde).collect()),
        V::Object(m) => serde_json::Value::Object(
            m.iter()
                .map(|(k, v)| (k.to_string_lossy(), value_to_serde(v)))
                .collect(),
        ),
    }
}

fn get<'c>(d: &'c Content, key: &str) -> &'c JsValue {
    static UNDEFINED: JsValue = JsValue::Undefined;
    d.get(&JsString::from(key)).unwrap_or(&UNDEFINED)
}

fn is_align(d: &Content, name: &str) -> bool {
    matches!(get(d, "align"), JsValue::String(s) if s.as_str() == Some(name))
}

/// How far a text layer's outline reaches past its letters, in layer pixels
/// (`d.stroke`); 0 for none.
pub fn text_outline(d: &Content) -> f64 {
    let width = get(d, "stroke").to_number();
    if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    }
}

/// `textGeometry(d)`, with room for the outline.
pub fn text_geometry(d: &Content, measure: &mut dyn TextMeasure) -> TextGeometry {
    let size = {
        let s = crate::scope::or0(get(d, "size").to_number());
        js_max(1.0, if s == 0.0 { 16.0 } else { s })
    };
    let outline = text_outline(d);
    let pad = (size * 0.6).ceil() + 24.0 + outline.ceil();
    let center = is_align(d, "center");
    let right = is_align(d, "right");
    let leading = get(d, "leading");
    let lh = size
        * if leading.truthy() {
            leading.to_number()
        } else {
            1.15
        };
    let measured = measure.measure_lines(&text_content(d));
    let mut w_max = 1.0;
    for m in &measured {
        w_max = js_max(w_max, m.width);
    }
    let paragraph = get(d, "paragraph").truthy();
    let bw = get(d, "boxWidth").to_number();
    let bh = get(d, "boxHeight").to_number();
    let paragraph_width = if paragraph && bw.is_finite() {
        js_max(1.0, bw)
    } else {
        0.0
    };
    let paragraph_height = if paragraph && bh.is_finite() {
        js_max(1.0, bh)
    } else {
        0.0
    };
    let w = js_max(w_max, paragraph_width).ceil() + pad * 2.0;
    let hh = js_max(lh * measured.len() as f64, paragraph_height).ceil() + pad * 2.0;
    let x = if center {
        w / 2.0
    } else if right {
        w - pad
    } else {
        pad
    };
    let anchor_x = x;
    let anchor_y = pad;
    let selection = |ink_of: fn(&MeasuredLine) -> [f64; 4], outline: f64| {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for (i, m) in measured.iter().enumerate() {
            let ink = ink_of(m);
            let baseline = pad + lh * i as f64 + size * 0.82;
            // Blink's TextMetrics: offsets from the alignment point.
            let dx = if center {
                m.width / 2.0
            } else if right {
                m.width
            } else {
                0.0
            };
            // `text_align_dx_` and the glyph bounds are `float`, and so is the
            // arithmetic (`-glyph_bounds.x() + text_align_dx_`).
            let left_metric = f64::from(-(ink[0] as f32) + dx as f32);
            let right_metric = f64::from(ink[2] as f32 - dx as f32);
            let ascent_metric = -ink[1];
            let descent_metric = ink[3];
            let fallback_left = if center {
                x - m.width / 2.0
            } else if right {
                x - m.width
            } else {
                x
            };
            let fallback_right = fallback_left + m.width;
            let horizontal = left_metric.is_finite()
                && right_metric.is_finite()
                && (left_metric != 0.0 || right_metric != 0.0);
            let left = if horizontal {
                x - left_metric
            } else {
                fallback_left
            };
            let right = if horizontal {
                x + right_metric
            } else {
                fallback_right
            };
            let top = if ascent_metric.is_finite() && ascent_metric > 0.0 {
                baseline - ascent_metric
            } else {
                baseline - size * 0.8
            };
            let bottom = if descent_metric.is_finite() && descent_metric >= 0.0 {
                baseline + descent_metric
            } else {
                baseline + size * 0.2
            };
            min_x = js_min(min_x, left);
            max_x = js_max(max_x, right);
            min_y = js_min(min_y, top);
            max_y = js_max(max_y, bottom);
        }
        if !min_x.is_finite() || max_x <= min_x {
            min_x = x - 0.5;
            max_x = x + 0.5;
        }
        if !min_y.is_finite() || max_y <= min_y {
            min_y = pad;
            max_y = pad + size;
        }
        let ip = clamp(size * 0.055, 3.0, 12.0);
        let reach = ip + outline;
        let mut sel = Selection {
            x0: min_x - anchor_x - reach,
            y0: min_y - anchor_y - reach,
            x1: max_x - anchor_x + reach,
            y1: max_y - anchor_y + reach,
            w: 0.0,
            h: 0.0,
        };
        if paragraph_width > 0.0 {
            sel.x0 = pad - anchor_x - ip;
            sel.x1 = pad + paragraph_width - anchor_x + ip;
            sel.y0 = pad - anchor_y - ip;
            let height = if bh > 0.0 {
                js_max(paragraph_height, lh)
            } else {
                lh * measured.len() as f64
            };
            sel.y1 = pad + height - anchor_y + ip;
        }
        sel.w = sel.x1 - sel.x0;
        sel.h = sel.y1 - sel.y0;
        sel
    };
    let sel = selection(|m| m.ink, outline);
    // An outline never moves the letters: anchoring measures without it.
    let anchor_box = selection(|m| m.anchor_ink, 0.0);
    TextGeometry {
        w,
        h: hh,
        anchor_x,
        anchor_y,
        selection: sel,
        anchor_box,
        lines: measured.into_iter().map(|m| m.text).collect(),
        line_height: lh,
        size,
        pad,
        x,
    }
}

impl<'d> Scope<'_, 'd> {
    /// `PM.raster(L, 1, T)`'s placement for a text layer: the raster box,
    /// anchor, and selection, with range fonts, animator poses, and the font
    /// anchor applied.
    pub fn text_raster(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
    ) -> JsResult<TextRaster> {
        self.text_raster_with(layer, time, measure, true, true)
    }

    /// The box an anchor edit on a font-anchored text layer starts from:
    /// the text as typography anchoring measures it, anchor applied. Level 1
    /// keeps today's raster selection as Canvas measured it
    /// ([`TextRaster::anchor_box`]); level 2 is its resting styled ink,
    /// the same box `level2_text` anchors against, so an edit never folds
    /// an animator's displacement into the recorded font bounds.
    pub fn text_anchor_box(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
    ) -> JsResult<Selection> {
        if crate::text_level2::is_level2(layer) {
            measure.require_ink();
            return self
                .level2_text(layer, time, measure, true, true)
                .map(|f| f.resting);
        }
        Ok(self.text_raster(layer, time, measure)?.anchor_box)
    }

    /// [`Self::text_raster`] with character animators and typography
    /// anchoring each on or off (the unanchored placement gives
    /// `PM.raster`'s `fontOffset`).
    pub fn text_raster_with(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
        animators: bool,
        anchor: bool,
    ) -> JsResult<TextRaster> {
        if crate::text_level2::is_level2(layer) {
            measure.require_ink();
            return self
                .level2_text(layer, time, measure, animators, anchor)
                .map(|f| f.raster());
        }
        let d = self.resolved_text_content(layer, time)?;
        let ld = node::member(Some(layer), "d");
        let count = |key: &str| {
            node::member(ld, key)
                .map(|n| node::get(n, b"length").truthy())
                .unwrap_or(false)
        };
        let has_animators = animators && count("animators");
        let has_styles = count("styles");
        let mut raster = if has_animators || has_styles {
            let layout = measure.glyph_layout(&text_content(&d));
            let mut state = self.text_animation_state(layer, time, &layout)?;
            if !animators {
                state.animators.clear();
            }
            self.animated_text_raster(&d, &layout, &state, measure)
        } else {
            let g = text_geometry(&d, measure);
            TextRaster {
                w: g.w,
                h: g.h,
                anchor_x: g.anchor_x,
                anchor_y: g.anchor_y,
                selection: g.selection,
                anchor_box: g.anchor_box,
            }
        };
        let reference = BoundsValues::of(node::member(ld, "fontAnchorBounds")).filter(|_| anchor);
        if let Some(reference) = reference {
            // Character animator movement must not be canceled by typography
            // anchoring. The recorded bounds are Canvas's measurement, so the
            // offset compares like with like and saved placement holds.
            let type_bounds = if has_animators {
                self.text_raster_with(layer, time, measure, false, false)?
                    .anchor_box
            } else {
                raster.anchor_box
            };
            let ax = self.channel(layer, "anchor.x", time)?;
            let ay = self.channel(layer, "anchor.y", time)?;
            let offset = font_anchor_offset(
                Some(&reference),
                Some(&BoundsValues::from(type_bounds.rect())),
                &ax,
                &ay,
            );
            raster.anchor_x -= offset.x;
            raster.anchor_y -= offset.y;
            raster.selection = raster.selection.shifted(offset.x, offset.y);
            raster.anchor_box = raster.anchor_box.shifted(offset.x, offset.y);
        }
        Ok(raster)
    }

    /// `rasterAnimatedText`'s placement.
    fn animated_text_raster(
        &mut self,
        d: &Content,
        layout: &GlyphLayout,
        state: &TextAnimation,
        measure: &mut dyn TextMeasure,
    ) -> TextRaster {
        let Some(raster) = self.animated_raster_glyphs(d, layout, state, measure) else {
            let g = text_geometry(d, measure);
            return TextRaster {
                w: g.w,
                h: g.h,
                anchor_x: g.anchor_x,
                anchor_y: g.anchor_y,
                selection: g.selection,
                anchor_box: g.anchor_box,
            };
        };
        let AnimatedRaster {
            x0,
            y0,
            x1,
            y1,
            letters,
            ..
        } = raster;
        let w = js_max(1.0, x1 - x0);
        let h = js_max(1.0, y1 - y0);
        let (selection, anchor_box) = if !state.styles.is_empty() {
            let s = Selection {
                x0,
                y0,
                x1,
                y1,
                w,
                h,
            };
            let [x0, y0, x1, y1] = letters;
            let anchor_box = Selection {
                x0,
                y0,
                x1,
                y1,
                w: js_max(1.0, x1 - x0),
                h: js_max(1.0, y1 - y0),
            };
            (s, anchor_box)
        } else {
            let g = text_geometry(d, measure);
            (g.selection, g.anchor_box)
        };
        TextRaster {
            w,
            h,
            anchor_x: -x0,
            anchor_y: -y0,
            selection,
            anchor_box,
        }
    }

    /// The glyphs `rasterAnimatedText` paints and the box they span, or
    /// `None` when the animation is settled (no range styles and every
    /// glyph at rest): that text renders exactly like plain text. Each
    /// glyph's `unit.x` includes the range-font advance shift; it is drawn
    /// at `(unit.x, baseline)` through its matrix.
    pub fn animated_raster_glyphs(
        &mut self,
        d: &Content,
        layout: &GlyphLayout,
        state: &TextAnimation,
        measure: &mut dyn TextMeasure,
    ) -> Option<AnimatedRaster> {
        let mut glyphs = self.animated_glyphs(d, layout, state);
        // A settled animation renders exactly like plain text.
        if state.styles.is_empty() && glyphs.iter().all(|g| g.is_identity()) {
            return None;
        }
        let base_font = text_content(d);
        let align = if is_align(d, "center") {
            0.5
        } else if is_align(d, "right") {
            1.0
        } else {
            0.0
        };
        // Range font metrics contribute to the following characters' advances.
        let mut lines: Vec<usize> = Vec::new();
        for g in &glyphs {
            if !lines.contains(&g.unit.line) {
                lines.push(g.unit.line);
            }
        }
        for line in lines {
            let mut advance = 0.0;
            for g in glyphs.iter_mut().filter(|g| g.unit.line == line) {
                g.unit.x += advance;
                let base = measure.plain_width(&base_font, &g.unit.text);
                let styled = measure.plain_width(&text_content(&g.style), &g.unit.text);
                advance += styled - base;
            }
            for g in glyphs.iter_mut().filter(|g| g.unit.line == line) {
                g.unit.x -= advance * align;
            }
        }
        let d_size = get(d, "size").to_number();
        let outline = text_outline(d);
        let mut letters = [0.0f64, 0.0f64, 1.0f64, js_max(1.0, d_size)];
        let mut outlined = letters;
        let mut baselines = Vec::with_capacity(glyphs.len());
        for g in &glyphs {
            let baseline = g.unit.y + d_size * 0.82;
            baselines.push(baseline);
            // NaN opacity draws nothing, as `g.opacity > 0` filters it.
            if g.opacity.is_nan() || g.opacity <= 0.0 {
                continue;
            }
            let w = measure.plain_width(&text_content(&g.style), &g.unit.text);
            let style_size = get(&g.style, "size").to_number();
            let h = if style_size == 0.0 || style_size.is_nan() {
                d_size
            } else {
                style_size
            };
            let m = g.matrix;
            let pad = 4.0 + g.blur * 2.0;
            for (b, o) in [(&mut letters, 0.0), (&mut outlined, outline)] {
                let (left, top, right, bottom) = (-o, -h - o, w + o, h * 0.3 + o);
                for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                    let xx = g.unit.x + m[0] * x + m[2] * y + m[4];
                    let yy = baseline + m[1] * x + m[3] * y + m[5];
                    b[0] = js_min(b[0], xx - pad);
                    b[1] = js_min(b[1], yy - pad);
                    b[2] = js_max(b[2], xx + pad);
                    b[3] = js_max(b[3], yy + pad);
                }
            }
        }
        // Whole pixels of room, so the letters keep their place in the pixel grid.
        let room = |i: usize| (outlined[i] - letters[i]).abs().ceil();
        Some(AnimatedRaster {
            glyphs,
            baselines,
            x0: letters[0] - room(0),
            y0: letters[1] - room(1),
            x1: letters[2] + room(2),
            y1: letters[3] + room(3),
            letters,
        })
    }

    /// `PM.textRasterGeometry(layer, scale, time)` without the canvas sizes:
    /// the plain text geometry (no animators, styles, or font anchor).
    pub fn text_geometry(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
    ) -> JsResult<TextGeometry> {
        if crate::text_level2::is_level2(layer) {
            measure.require_ink();
            let f = self.level2_text(layer, time, measure, false, false)?;
            let r = f.raster();
            return Ok(TextGeometry {
                w: r.w,
                h: r.h,
                anchor_x: r.anchor_x,
                anchor_y: r.anchor_y,
                selection: r.selection,
                anchor_box: r.anchor_box,
                lines: f.layout.lines.iter().map(|l| l.text.clone()).collect(),
                line_height: f.layout.lines.first().map_or(0.0, |l| l.height),
                size: f.size,
                pad: 0.0,
                x: r.anchor_x,
            });
        }
        let d = self.resolved_text_content(layer, time)?;
        Ok(text_geometry(&d, measure))
    }

    /// `PM.textLayout(layer, time)`.
    pub fn text_layout(
        &mut self,
        layer: &'d Node,
        time: f64,
        measure: &mut dyn TextMeasure,
    ) -> JsResult<GlyphLayout> {
        if crate::text_level2::is_level2(layer) {
            return self
                .level2_text(layer, time, measure, false, false)
                .map(|f| f.layout.units);
        }
        let d = self.resolved_text_content(layer, time)?;
        Ok(measure.glyph_layout(&text_content(&d)))
    }
}
