//! Files onto the board, dropped from Finder or pasted: each becomes its
//! element (footage, an image, a web page or a file card), laid out in a row
//! centred where they land, at a size that reads at a glance.
use crate::{
    canvas::Canvas,
    geometry::{self, P},
};
use gpui::*;
use pm_storyboard::{Element, Id, Kind, Media, Op};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

/// A picture's or a clip's long side when it lands (canvas units), and the
/// gap between files dropped together.
const LONG: f64 = 480.;
const GAP: f64 = 24.;

const VIDEO: &[&str] = &["mov", "mp4", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "3gp", "mpg", "mpeg", "hevc"];
const PICTURE: &[&str] = &["png", "jpg", "jpeg", "gif", "heic", "heif", "webp", "tif", "tiff", "bmp", "avif", "psd"];
const PAGE: &[&str] = &["html", "htm"];

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// Where a storyboard keeps the pictures it makes and is given: a folder
/// beside its file.
pub(crate) fn media_folder(file: &Path, name: &str) -> PathBuf {
    file.parent().unwrap_or(Path::new(".")).join(format!("{name} Media"))
}

/// A picture's pixel size, read from its header.
pub(crate) fn picture_size(path: &Path) -> Option<(u32, u32)> {
    image::image_dimensions(path).ok().filter(|(w, h)| *w > 0 && *h > 0)
}

/// The box a picture of `size` lands at: its long side [`LONG`].
pub(crate) fn fit(size: Option<(u32, u32)>) -> (f64, f64) {
    match size {
        Some((w, h)) if w >= h => (LONG, (LONG * f64::from(h) / f64::from(w)).round().max(1.)),
        Some((w, h)) => ((LONG * f64::from(w) / f64::from(h)).round().max(1.), LONG),
        None => (LONG, (LONG * 9. / 16.).round()),
    }
}

fn media(path: &Path, size: Option<(u32, u32)>) -> Media {
    let mut m = Media::new(path.to_string_lossy());
    m.size = std::fs::metadata(path).ok().map(|m| m.len());
    m.width = size.map(|s| s.0);
    m.height = size.map(|s| s.1);
    m
}

/// The element a file becomes, at the origin.
pub(crate) fn element_for(path: &Path, id: Id) -> Element {
    let ext = extension(path);
    let (kind, (w, h)) = if VIDEO.contains(&ext.as_str()) {
        let size = crate::video::natural_size(path);
        (Kind::Footage(pm_storyboard::Footage { media: media(path, size), ..Default::default() }), fit(size))
    } else if PICTURE.contains(&ext.as_str()) {
        let size = picture_size(path);
        (Kind::Image(pm_storyboard::Image { media: media(path, size), generated: None }), fit(size))
    } else if PAGE.contains(&ext.as_str()) {
        let kind = Kind::Html(pm_storyboard::Html { media: media(path, None), ..Default::default() });
        let size = kind.default_size();
        (kind, size)
    } else {
        let mut m = media(path, None);
        m.kind = (!ext.is_empty()).then(|| format!("{} file", ext.to_ascii_uppercase()));
        let kind = Kind::File(pm_storyboard::File { media: m });
        let size = kind.default_size();
        (kind, size)
    };
    Element::new(id, 0., 0., w, h, kind)
}

impl Canvas {
    pub(crate) fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let at = self.canvas_point(window.mouse_position());
        window.focus(&self.focus, cx);
        self.import_paths(paths, at, cx);
    }

    /// Adds `paths` in a row centred on `at`, as one undo step; those that
    /// land on a frame go in it.
    pub(crate) fn import_paths(&mut self, paths: &[PathBuf], at: P, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let doc = self.board.read(cx).shared();
        let mut used = HashSet::new();
        let mut elements: Vec<Element> = paths
            .iter()
            .map(|p| {
                let mut id = doc.fresh_id();
                while !used.insert(id) {
                    id = doc.fresh_id();
                }
                element_for(p, id)
            })
            .collect();
        let total: f64 = elements.iter().map(|e| e.w).sum::<f64>() + GAP * (elements.len() - 1) as f64;
        let mut x = at.0 - total / 2.;
        for e in &mut elements {
            e.x = x.round();
            e.y = (at.1 - e.h / 2.).round();
            x += e.w + GAP;
        }
        let ids: Vec<Id> = elements.iter().map(|e| e.id).collect();
        let mut ops: Vec<Op> = elements.into_iter().map(|element| Op::Add { element, index: None }).collect();
        for id in &ids {
            let r = ops.iter().find_map(|op| match op {
                Op::Add { element, .. } if element.id == *id => Some(geometry::element_rect(element)),
                _ => None,
            });
            if let Some(frame) = r.and_then(|r| geometry::frame_under(&doc, &r, &[])) {
                ops.push(Op::Frame { ids: vec![*id], frame: Some(frame) });
            }
        }
        self.seal(cx);
        if self.apply(ops, None, cx).is_some() {
            self.selected = ids;
            self.set_tool(crate::tool::Tool::Select, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn files_land_at_a_readable_size_in_their_own_shape() {
        assert_eq!(fit(Some((1920, 1080))), (480., 270.));
        assert_eq!(fit(Some((1080, 1920))), (270., 480.));
        assert_eq!(fit(None), (480., 270.));
        let e = element_for(Path::new("/tmp/brief.pdf"), Id::random());
        let Kind::File(f) = &e.kind else { panic!() };
        assert_eq!(f.media.kind.as_deref(), Some("PDF file"));
        assert!(matches!(element_for(Path::new("/x/site.html"), Id::random()).kind, Kind::Html(_)));
    }
}
