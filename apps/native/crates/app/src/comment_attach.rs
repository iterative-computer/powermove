//! File lifetime and annotated frames for viewer comments.
use crate::session::Controller;
use gpui::*;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The pen a comment is drawn with: the system red, this wide in points.
pub(crate) const PEN: u32 = 0xff3b30;
pub(crate) const PEN_WIDTH: f64 = 4.;
/// The widest picture attached (what the viewer holds, `Picture::srgb8`).
pub(crate) const STILL_WIDTH: u32 = 1280;

pub(crate) fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    drop(writer);
    Ok(bytes)
}

#[cfg(test)]
pub(crate) fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("frame too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    if info.color_type != png::ColorType::Rgba {
        return Err("Unexpected frame format".into());
    }
    Ok((info.width, info.height, buf))
}

/// Draws `strokes` (polylines in the picture's pixels) onto it in `color`,
/// `radius` pixels round, anti-aliased. Only the strokes' own bounds are
/// visited.
pub(crate) fn burn(image: &mut image::RgbaImage, strokes: &[Vec<[f64; 2]>], radius: f64, color: u32) {
    let (width, height) = image.dimensions();
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &[x, y] in strokes.iter().flatten() {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    let pad = radius + 2.;
    let (bx0, by0) = ((x0 - pad).floor().max(0.), (y0 - pad).floor().max(0.));
    let bx1 = (x1 + pad).ceil().min(f64::from(width));
    let by1 = (y1 + pad).ceil().min(f64::from(height));
    if !(bx0 < bx1 && by0 < by1) {
        return;
    }
    let (ox, oy) = (bx0 as u32, by0 as u32);
    let (bw, bh) = ((bx1 - bx0) as u32, (by1 - by0) as u32);
    // Coverage per pixel first, so overlapping stamps never darken.
    let mut cover = vec![0f32; bw as usize * bh as usize];
    let mut stamp = |cx: f64, cy: f64| {
        let (sx0, sx1) = ((cx - radius - 1.).floor().max(bx0), (cx + radius + 1.).ceil().min(bx1 - 1.));
        let (sy0, sy1) = ((cy - radius - 1.).floor().max(by0), (cy + radius + 1.).ceil().min(by1 - 1.));
        if sx0 > sx1 || sy0 > sy1 {
            return;
        }
        for y in sy0 as u32..=sy1 as u32 {
            for x in sx0 as u32..=sx1 as u32 {
                let d = (f64::from(x) + 0.5 - cx).hypot(f64::from(y) + 0.5 - cy);
                let c = &mut cover[(y - oy) as usize * bw as usize + (x - ox) as usize];
                *c = c.max((radius + 0.5 - d).clamp(0., 1.) as f32);
            }
        }
    };
    for stroke in strokes {
        let Some(&[x, y]) = stroke.first() else { continue };
        stamp(x, y);
        for pair in stroke.windows(2) {
            let ([ax, ay], [bx, by]) = (pair[0], pair[1]);
            let steps = ((bx - ax).hypot(by - ay) / (radius / 2.).max(0.5)).ceil().max(1.) as usize;
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                stamp(ax + (bx - ax) * t, ay + (by - ay) * t);
            }
        }
    }
    let pen = [16, 8, 0].map(|shift| f64::from(color >> shift & 0xff));
    for (i, a) in cover.into_iter().enumerate().filter(|(_, a)| *a > 0.) {
        let a = f64::from(a);
        let px = image.get_pixel_mut(ox + i as u32 % bw, oy + i as u32 / bw);
        for (c, pen) in px.0.iter_mut().zip(pen) {
            *c = (f64::from(*c) * (1. - a) + pen * a).round() as u8;
        }
        px.0[3] = (f64::from(px.0[3]) * (1. - a) + 255. * a).round() as u8;
    }
}

/// `still` (the whole composition, `size` pixels) with a comment's area
/// outlined, or its point ringed, in `accent`, and its drawing over that.
pub(crate) fn mark_up(
    still: &mut image::RgbaImage,
    size: [f64; 2],
    area: [f64; 4],
    ink: &[Vec<[f64; 2]>],
    accent: u32,
) {
    let (w, h) = still.dimensions();
    let scale = [f64::from(w) / size[0].max(1.), f64::from(h) / size[1].max(1.)];
    let to = |[x, y]: [f64; 2]| [x * scale[0], y * scale[1]];
    // The picture stands about as large as the viewer: the same line.
    let line = f64::from(w.max(h)) / f64::from(STILL_WIDTH);
    let [x, y, aw, ah] = area;
    let outline = if aw > 0. && ah > 0. {
        [[x, y], [x + aw, y], [x + aw, y + ah], [x, y + ah], [x, y]].map(to).to_vec()
    } else {
        let [cx, cy] = to([x, y]);
        (0..=32)
            .map(|i| f64::from(i) / 32. * std::f64::consts::TAU)
            .map(|a| [cx + a.cos() * 9. * line, cy + a.sin() * 9. * line])
            .collect()
    };
    burn(still, &[outline], (line * 1.25).max(0.75), accent);
    let ink: Vec<Vec<[f64; 2]>> = ink.iter().map(|s| s.iter().copied().map(to).collect()).collect();
    burn(still, &ink, (PEN_WIDTH / 2. * line * 1.25).max(1.), PEN);
}

/// Where a comment's files are; gone with it unless the comment was added
/// and has some.
pub(crate) struct Folder {
    pub path: PathBuf,
    keep: AtomicBool,
}
impl Folder {
    pub fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self { path, keep: AtomicBool::new(false) })
    }
    pub fn keep(&self) {
        self.keep.store(true, Ordering::Release);
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        if !*self.keep.get_mut() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

impl Controller {
    /// Where the composition is drawn in the window, at what scale (the
    /// viewer's frame; `None` while it shows nothing).
    pub(crate) fn composition_frame(&self) -> Option<crate::gizmo::ViewFrame> {
        let slot = self.host.borrow().viewer_rect.get()?;
        let scale = self.view.scale.get();
        let (w, h) = (self.dimensions[0] * scale, self.dimensions[1] * scale);
        Some(crate::gizmo::ViewFrame {
            origin: point(
                px(slot.x + (slot.w - w as f32) / 2. + self.view.shown_pan()[0] as f32),
                px(slot.y + (slot.h - h as f32) / 2. + self.view.shown_pan()[1] as f32),
            ),
            scale,
            size: self.dimensions,
        })
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's own `test` would come with it.
    use super::{PEN, burn, decode_png, encode_png, mark_up};

    #[test]
    fn a_drawing_is_burned_in_and_stays_inside_the_picture() {
        let mut image = image::RgbaImage::new(20, 10);
        // Across the middle, running off the right edge.
        burn(&mut image, &[vec![[2., 5.], [30., 5.]]], 1.5, PEN);
        let at = |image: &image::RgbaImage, x, y| image.get_pixel(x, y).0;
        assert_eq!(at(&image, 10, 5), [255, 59, 48, 255], "on the line: the pen");
        assert_eq!(at(&image, 19, 5), [255, 59, 48, 255], "to the picture's edge");
        assert_eq!((at(&image, 10, 0), at(&image, 0, 9)), ([0; 4], [0; 4]), "off it: untouched");
        let before = image.clone();
        burn(&mut image, &[vec![]], 1.5, PEN);
        burn(&mut image, &[vec![[100., 100.], [120., 100.]]], 1.5, PEN);
        assert_eq!(image, before);
    }
    #[test]
    fn a_comments_marks_land_where_they_were_made_at_any_picture_size() {
        // Half the composition's size.
        let mut still = image::RgbaImage::from_pixel(640, 360, image::Rgba([0, 0, 0, 255]));
        mark_up(&mut still, [1280., 720.], [200., 100., 400., 200.], &[vec![[800., 600.], [900., 600.]]], 0xff8000);
        let at = |x, y| still.get_pixel(x, y).0;
        let edge = at(200, 50);
        assert!(edge[0] > 150 && edge[2] == 0, "the area's top edge: {edge:?}");
        assert_eq!(at(200, 100)[..3], [0, 0, 0], "nothing over what it is about");
        assert_eq!(at(425, 300)[..3], [255, 59, 48], "the drawing");
    }
    #[test]
    fn a_picture_goes_through_png_unchanged() {
        let rgba: Vec<u8> = (0..16u8).flat_map(|i| [i, 2 * i, 255 - i, 255]).collect();
        let png = encode_png(4, 4, &rgba).unwrap();
        assert_eq!(decode_png(&png).unwrap(), (4, 4, rgba));
    }
}
