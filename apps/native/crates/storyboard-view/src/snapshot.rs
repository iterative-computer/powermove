//! Pictures of a board for agents (`storyboard_view`): the board as the
//! person sees it, painted by the canvas's own paint into a texture nobody
//! watches, with its frame titles and comment pins and without selection
//! or tool chrome. A picture is taken once every image it shows has been
//! decoded, so an agent never sees an empty tile a person would see filled.
use crate::{
    camera::{Camera, Rect},
    geometry,
    media::MediaCache,
    paint::{self, Look, Painted, Scene, Sketches, Titles},
    theme,
};
use gpui::*;
use pm_storyboard::{Document, Id};

/// The most pixels a picture is on either side.
pub const MAX_SIDE: u32 = 4096;
/// The fewest pixels a picture is wide.
pub const MIN_SIDE: u32 = 64;
/// How wide a picture is when the agent names no width.
pub const WIDTH: u32 = 1600;
/// The room round what a picture shows, in the picture's points.
const MARGIN: f64 = 24.;
/// What a picture of an empty board shows: a 16:9 stretch round the origin.
const EMPTY: Rect = Rect::new(-480., -270., 960., 540.);

/// What a picture shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Subject {
    /// Everything on the board, framed as Zoom to Fit frames it.
    Board,
    /// One element (a frame with everything in it).
    Element(Id),
    /// A rectangle of the canvas.
    Region(Rect),
}

/// The canvas a picture of `subject` frames (before its margin); none when
/// the element isn't on the board.
pub fn subject(doc: &Document, subject: &Subject) -> Option<Rect> {
    match subject {
        Subject::Board => Some(geometry::content(doc).unwrap_or(EMPTY)),
        Subject::Element(id) => geometry::union(doc, &[*id]),
        Subject::Region(r) => Some(*r),
    }
}

/// A picture's size in pixels: `rect`'s shape, `width` wide (or less, so
/// neither side passes [`MAX_SIDE`]).
pub fn pixels(rect: &Rect, width: u32) -> (u32, u32) {
    let aspect = (rect.w.max(1.) / rect.h.max(1.)).clamp(1. / 64., 64.);
    let mut w = f64::from(width.clamp(MIN_SIDE, MAX_SIDE));
    let mut h = w / aspect;
    if h > f64::from(MAX_SIDE) {
        h = f64::from(MAX_SIDE);
        w = h * aspect;
    }
    (w.round().max(1.) as u32, h.round().max(1.) as u32)
}

fn picture_camera(rect: &Rect, (w, h): (f64, f64), margin: f64) -> Camera {
    let zoom = ((w - 2. * margin).max(1.) / rect.w.max(1.))
        .min((h - 2. * margin).max(1.) / rect.h.max(1.))
        .min(Camera::MAX_ZOOM);
    Camera {
        x: rect.x + rect.w / 2. - w / (2. * zoom),
        y: rect.y + rect.h / 2. - h / (2. * zoom),
        zoom,
    }
}

/// Paints pictures, with its own decoded images (kept a while, so an
/// agent's next look at the same board is quick).
pub struct Pictures {
    media: MediaCache,
    sketches: Sketches,
    /// Whether a wait for the pictures the last paint lacked is under way.
    waiting: bool,
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            media: MediaCache::for_pictures(metal::Device::system_default().as_ref()),
            sketches: Sketches::default(),
            waiting: false,
        }
    }
}

impl Pictures {
    /// Paints `rect` of `doc`, `pixels` in size: the picture and the canvas
    /// it covers, once every image in it is decoded. `None` while some are
    /// decoding: they have been asked for, and this entity notifies as they
    /// arrive, to be painted again.
    pub fn paint(
        &mut self,
        doc: &Document,
        rect: &Rect,
        pixels: (u32, u32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Option<(GpuSnapshot, Rect)>> {
        self.paint_with_margin(doc, rect, pixels, MARGIN, window, cx)
    }

    /// Like [`Self::paint`], with a caller's inset in picture points.
    pub fn paint_with_margin(
        &mut self,
        doc: &Document,
        rect: &Rect,
        pixels: (u32, u32),
        margin: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Option<(GpuSnapshot, Rect)>> {
        self.media.sweep();
        let scale = f64::from(window.scale_factor());
        let points = (f64::from(pixels.0) / scale, f64::from(pixels.1) / scale);
        let camera = picture_camera(rect, points, margin);
        let area = size(px(points.0 as f32), px(points.1 as f32));
        let mut painted = Painted::default();
        let (media, sketches) = (&mut self.media, &mut self.sketches);
        let picture = window.paint_offscreen_gpu(area, cx, |window, cx| {
            let scene = Scene { doc, version: None, camera, origin: Point::default(), size: area };
            window.paint_quad(PaintQuad::new(scene.whole()).background(theme::hex(theme::CANVAS, 1.)));
            let look = Look { comments: true, ..Look::default() };
            paint::board(&scene, &look, media, sketches, &mut painted, window, cx);
            paint::overlay(&scene, &look, &mut Titles::default(), &mut painted, window, cx);
        })?;
        self.sketches.retain(doc);
        if painted.decode.is_empty() {
            return Ok(Some((picture, camera.visible(points.0, points.1))));
        }
        if !self.waiting {
            self.waiting = true;
            cx.spawn(async move |this, cx| {
                cx.background_spawn(async { crate::media::arrival() }).await;
                let _ = this.update(cx, |p, cx| {
                    p.waiting = false;
                    cx.notify();
                });
            })
            .detach();
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn a_picture_keeps_its_subjects_shape_within_the_largest_side() {
        assert_eq!(pixels(&Rect::new(0., 0., 1920., 1080.), 1600), (1600, 900));
        assert_eq!(pixels(&Rect::new(0., 0., 100., 1000.), 1600), (410, 4096));
        assert_eq!(pixels(&Rect::new(0., 0., 100., 100.), 9000), (4096, 4096));
        assert_eq!(pixels(&Rect::new(0., 0., 100., 100.), 10), (64, 64));
    }

    #[test]
    fn an_empty_board_is_pictured_round_its_origin() {
        let doc = Document::new("Empty");
        assert_eq!(subject(&doc, &Subject::Board), Some(EMPTY));
        let missing = Id::random();
        assert_eq!(subject(&doc, &Subject::Element(missing)), None);
    }

    #[test]
    fn a_large_note_fits_whole_with_the_posters_safe_inset() {
        let note = Rect::new(-10., 45., 9000., 16_000.);
        let camera = picture_camera(&note, (320., 180.), 12.);
        assert!(camera.zoom < Camera::MIN_ZOOM);
        let fitted = camera.rect_to_screen(&note);
        assert!((fitted.y - 12.).abs() < 1e-6);
        assert!((fitted.bottom() - 168.).abs() < 1e-6);
        assert!(fitted.x >= 12. && fitted.right() <= 308.);
    }
}
