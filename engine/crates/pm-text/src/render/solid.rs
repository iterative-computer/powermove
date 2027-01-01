//! Closed contours for extrusion, grouped by visible glyph.
use crate::compat::TextContent;
use crate::project_fonts::FontSet;
use std::sync::Arc;

/// The same request for the project font report and for drawing.
pub fn content(family: Option<&str>, weight: f32) -> TextContent {
    TextContent {
        font: family.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        size: Some(1000.),
        weight: Some(f64::from(weight.clamp(1., 1000.))),
        ..Default::default()
    }
}

/// A shape is its outer ring followed by its holes. Rings close implicitly.
pub type Shape = Vec<Vec<[f64; 2]>>;

#[cfg(not(feature = "system"))]
pub fn glyphs(_: Option<&Arc<FontSet>>, _: &TextContent, _: &str, _: f64, _: f64, _: f64) -> Result<Vec<Vec<Shape>>, String> {
    Err("The outlines of these letters were not sent".into())
}

/// Center each line on x 0, with the last baseline at y 0 and y down.
#[cfg(feature = "system")]
pub fn glyphs(
    project: Option<&Arc<FontSet>>, content: &TextContent, text: &str,
    high: f64, spacing: f64, line: f64,
) -> Result<Vec<Vec<Shape>>, String> {
    use super::outline::{Coords, FaceRef, GlyphStyle, Outlines, synthetic_bold_width};
    use super::scene::{PathStyle, PlacedPath, filled_contours};
    use crate::compat::{Compat, canvas::canvas_font};
    use crate::font::FontResolver;
    use kurbo::{Affine, Shape as _};
    use skrifa::{MetadataProvider, instance::{Size, LocationRef}};

    let mut fonts = crate::registry::LinuxRegistry::new();
    fonts.use_fonts(project);
    let canvas = canvas_font(content, None);
    let face = canvas.names().find_map(|name| fonts.family(name, &canvas.desc))
        .ok_or("No font is available to draw these letters")?;
    let info = fonts.face(face);
    let face = FaceRef::of(info);
    let font = face.font().ok_or("Could not read the letters' font")?;
    let mut outlines = Outlines::new();
    let axes = font.axes().location(info.coords.iter().map(|(tag, value)| (skrifa::Tag::from_u32(*tag), *value)));
    let cap = font.metrics(Size::new(1000.), LocationRef::new(axes.coords())).cap_height
        .filter(|h| *h > 0.).map(f64::from)
        .or_else(|| {
            let h = font.charmap().map('H')?;
            let path = outlines.raw(face, Coords::User(&info.coords), h.to_u32(), 1000.)?;
            Some(path.bounding_box().height())
        }).unwrap_or(700.);
    let em = 1000. * high / cap.max(100.);
    let step = spacing * em;
    let mut style = content.clone();
    style.size = Some(em);
    let mut layout = Compat::new(fonts);
    let rows = text.split('\n').count();
    let mut out = Vec::new();
    for (row, words) in text.split('\n').enumerate() {
        let (runs, width) = layout.text_runs(&style, words, 0.);
        let n = runs.iter().map(|r| r.glyphs.len()).sum::<usize>();
        let mut x = -0.5 * (width + n.saturating_sub(1) as f64 * step);
        let y = -((rows - row - 1) as f64) * line * high;
        for run in runs {
            let info = layout.resolver().face(run.face);
            let face = FaceRef::of(info);
            let bold = if run.synthetic_bold { synthetic_bold_width(f64::from(run.size)) / 2. } else { 0. };
            let style = GlyphStyle {
                size: run.size, synthetic_bold: (bold, bold), smooth: (0., 0.),
                skew: 0., expand_tolerance: 0.01,
            };
            for glyph in run.glyphs {
                if glyph.id == 0 {
                    return Err("The font has no glyph for part of this text".into());
                }
                let transform = Affine::translate((x + glyph.x, y + glyph.y));
                x += step;
                let Some(ink) = outlines.get(face, Coords::User(&run.coords), glyph.id, style) else {
                    if info.facts.has_color_table {
                        return Err(format!("{} has no outline for this glyph", info.postscript_name));
                    }
                    continue;
                };
                let placed = PlacedPath { path: ink.path.clone(), transform, style: PathStyle::Fill };
                let shapes = filled_contours(&placed, Affine::IDENTITY, 0.03);
                if !shapes.is_empty() {
                    out.push(shapes);
                    if out.len() > 2000 {
                        return Err("That is too much text for one shape".into());
                    }
                }
            }
        }
    }
    Ok(out)
}
