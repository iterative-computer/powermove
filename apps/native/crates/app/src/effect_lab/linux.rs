//! Paint an effect sheet's title and score with the editor's own text
//! system. It runs on a worker, independent of any open window.
use anyhow::Result;
use gpui::{
    GlyphRenderMode, LineLayout, PlatformTextSystem, PreparedRasterStyle, RasterizedGlyphFormat,
    RenderGlyphParams, TextRun, TextSystem, WindowTextSystem, font, px,
};
use std::sync::Arc;

pub(super) fn paint_label(
    width: u32,
    height: u32,
    title: &str,
    score: Option<&str>,
) -> Result<(Vec<u8>, String)> {
    let fonts = crate::text_host::interface_text_system();
    let text = WindowTextSystem::new(Arc::new(TextSystem::new(fonts.clone())));
    let size = px(if width < 64 { 12. } else { 15. });
    let shape = |line: &str| {
        text.layout_line(
            line,
            size,
            &[TextRun {
                len: line.len(),
                font: font("Inter"),
                color: gpui::rgb_to_hsla(gpui::rgb(0xffffff)),
                background_color: None,
                underline: None,
                strikethrough: None,
                letter_spacing: None,
            }],
        )
    };
    let score_line = score.map(shape);
    let score_width = score_line.as_ref().map_or(0., |line| f32::from(line.width));
    let padding = if width < 64 { 3. } else { 8. };
    let row = if height == 44 { 22 } else { height };
    let mut available = width as f32 - padding * 2.;
    if height == row && score.is_some() {
        available -= score_width + 8.;
    }
    let title = super::fit_title(title, |s| f32::from(shape(s).width) <= available);
    let mut pixels = [26, 26, 26, 255].repeat((width * height) as usize);
    let mut paint = |line: &LineLayout, x: f32, top: u32| -> Result<()> {
        let baseline = top as f32 + (row as f32 + f32::from(line.ascent - line.descent)) * 0.5;
        for run in &line.paint_fragments {
            for glyph in run.glyphs.iter() {
                let mask = fonts.rasterize_glyph(&RenderGlyphParams {
                    font_id: run.font_id,
                    glyph_id: glyph.id,
                    font_size: run.font_size,
                    subpixel_variant: Default::default(),
                    scale_factor: 1.,
                    raster_style: PreparedRasterStyle::independent(GlyphRenderMode::Grayscale),
                })?;
                let left =
                    (x + f32::from(glyph.position.x)).round() as i32 + mask.bounds.origin.x.0;
                let above = (baseline + f32::from(glyph.position.y)).round() as i32
                    + mask.bounds.origin.y.0;
                let stride = if mask.format == RasterizedGlyphFormat::AlphaMask {
                    1
                } else {
                    4
                };
                for (i, src) in mask.pixels.chunks_exact(stride).enumerate() {
                    let x = (left + i as i32 % mask.size.width.0) as u32;
                    let y = (above + i as i32 / mask.size.width.0) as u32;
                    if x >= width || !(top..top + row).contains(&y) {
                        continue;
                    }
                    let offset = ((y * width + x) * 4) as usize;
                    for (c, dst) in pixels[offset..offset + 3].iter_mut().enumerate() {
                        let (value, alpha) = match mask.format {
                            RasterizedGlyphFormat::AlphaMask => (255, src[0]),
                            RasterizedGlyphFormat::BgraColor => (src[2 - c], src[3]),
                            RasterizedGlyphFormat::BgraSubpixelMask => (255, src[2 - c]),
                        };
                        let a = u16::from(alpha);
                        *dst = ((u16::from(*dst) * (255 - a) + u16::from(value) * a + 127) / 255)
                            as u8;
                    }
                }
            }
        }
        Ok(())
    };
    paint(&shape(&title), padding, 0)?;
    if let Some(line) = score_line {
        paint(
            &line,
            (width as f32 - padding - score_width).max(padding),
            height - row,
        )?;
    }
    Ok((
        pixels,
        match score {
            Some(score) => format!("{title} · {score}"),
            None => title,
        },
    ))
}
