//! Pictures of a board for agents (`storyboard_view`): the board as the
//! person sees it, painted by the canvas's own paint into a texture nobody
//! watches, with its frame titles and comment pins and without selection
//! or tool chrome. A picture is taken once every image it shows has been
//! decoded, so an agent never sees an empty tile a person would see filled.
use crate::{
    camera::{Camera, Rect},
    geometry,
    media::MediaCache,
    paint::{self, Look, Painted, Scene, Sketches},
    theme,
};
use gpui::*;
use pm_storyboard::{Document, Id};
use std::{collections::HashSet, path::PathBuf};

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

/// Paints pictures, with its own decoded images (kept a while, so an
/// agent's next look at the same board is quick).
pub struct Pictures {
    media: MediaCache,
    sketches: Sketches,
    decoding: HashSet<(PathBuf, u32)>,
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            media: MediaCache::new(metal::Device::system_default().as_ref()),
            sketches: Sketches::default(),
            decoding: HashSet::new(),
        }
    }
}

impl Pictures {
    /// Paints `rect` of `doc`, `pixels` in size: the picture and the canvas
    /// it covers, once every image in it is decoded. `None` while some are
    /// decoding: they have been asked for, and this entity notifies as each
    /// arrives, to be painted again.
    pub fn paint(
        &mut self,
        doc: &Document,
        rect: &Rect,
        pixels: (u32, u32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Option<(GpuSnapshot, Rect)>> {
        self.media.sweep();
        for image in self.media.take_retired() {
            let _ = window.drop_image(image);
        }
        let scale = f64::from(window.scale_factor());
        let points = (f64::from(pixels.0) / scale, f64::from(pixels.1) / scale);
        let camera = Camera::fit(rect, points.0, points.1, MARGIN, Camera::MAX_ZOOM);
        let area = size(px(points.0 as f32), px(points.1 as f32));
        let mut painted = Painted::default();
        let (media, sketches) = (&mut self.media, &mut self.sketches);
        let picture = window.paint_offscreen_gpu(area, cx, |window, cx| {
            let scene = Scene { doc, camera, origin: Point::default(), size: area };
            window.paint_quad(PaintQuad::new(scene.whole()).background(theme::hex(theme::CANVAS, 1.)));
            let look = Look { comments: true, ..Look::default() };
            paint::board(&scene, &look, media, sketches, &mut painted, window, cx);
            paint::overlay(&scene, &look, &mut painted, window, cx);
        })?;
        self.sketches.retain(doc);
        for (path, bucket) in painted.decode {
            if !self.decoding.insert((path.clone(), bucket)) {
                continue;
            }
            cx.spawn(async move |this, cx| {
                let decoded = cx
                    .background_spawn({
                        let path = path.clone();
                        async move { crate::media::decode(&path, bucket) }
                    })
                    .await;
                let _ = this.update(cx, |p, cx| {
                    p.decoding.remove(&(path.clone(), bucket));
                    p.media.finish(path, bucket, decoded);
                    cx.notify();
                });
            })
            .detach();
        }
        if !self.decoding.is_empty() {
            return Ok(None);
        }
        Ok(Some((picture, camera.visible(points.0, points.1))))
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
}
