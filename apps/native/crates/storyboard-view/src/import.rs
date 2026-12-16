//! Files onto the board, dropped from Finder, pasted or chosen from the +
//! menu: each becomes its element (footage, an image, a web page, a YouTube
//! video from a link saved as a file, or a file card), laid out in a row
//! centred where they land, at a size that reads at a glance. The + menu
//! also takes a YouTube link.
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

/// A picture's pixel size as it shows (its orientation applied), read from
/// its header.
pub(crate) fn picture_size(path: &Path) -> Option<(u32, u32)> {
    pm_storyboard_media::images::info(path)
        .ok()
        .map(|i| (i.width, i.height))
        .filter(|(w, h)| *w > 0 && *h > 0)
}

/// The link an internet shortcut holds: a `.webloc` (Safari's, Finder's)
/// or a `.url`.
pub(crate) fn shortcut_link(path: &Path) -> Option<String> {
    use objc2_foundation::{NSDictionary, NSString, NSURL};
    match extension(path).as_str() {
        "url" => std::fs::read_to_string(path)
            .ok()?
            .lines()
            .find_map(|l| l.trim().strip_prefix("URL=").map(|u| u.trim().to_string())),
        "webloc" => {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // SAFETY: a property list file's top dictionary, read as objects.
            let plist =
                unsafe { NSDictionary::<NSString, objc2::runtime::AnyObject>::dictionaryWithContentsOfURL_error(&url) }.ok()?;
            let link = plist.objectForKey(&NSString::from_str("URL"))?;
            link.downcast::<NSString>().ok().map(|s| s.to_string())
        }
        _ => None,
    }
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

/// What the board's + menu brings in from outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insert {
    /// Files chosen in an Open panel: footage, pictures, pages, any file.
    Files,
    /// A YouTube video, from its link.
    YouTube,
}

impl Insert {
    /// The + menu's import items, in their order.
    pub fn items() -> [Insert; 2] {
        [Insert::Files, Insert::YouTube]
    }

    /// The item's title in the menu.
    pub fn title(self) -> &'static str {
        match self {
            Insert::Files => "Choose Files…",
            Insert::YouTube => "YouTube Video…",
        }
    }
}

/// The element a file becomes, at the origin.
pub(crate) fn element_for(path: &Path, id: Id) -> Element {
    let ext = extension(path);
    if let Some(e) = shortcut_link(path).and_then(|link| crate::youtube::element_for(&link, id, (0., 0.))) {
        return e;
    }
    let (kind, (w, h)) = if VIDEO.contains(&ext.as_str()) {
        let info = pm_storyboard_media::player::info(path).ok();
        let size = info.as_ref().map(|i| (i.width, i.height));
        let mut m = media(path, size);
        if let Some(i) = &info {
            m.duration = Some(i.duration);
            m.fps = (i.fps > 0.).then_some(i.fps);
            m.audio = Some(i.audio);
        }
        (Kind::Footage(pm_storyboard::Footage { media: m, ..Default::default() }), fit(size))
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
    /// Runs one of the + menu's import items: what it brings lands in the
    /// free place nearest the middle of the view, beside the work there,
    /// selected and in view, as one undo step.
    pub fn insert(&mut self, item: Insert, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        match item {
            Insert::Files => self.choose_files(cx),
            Insert::YouTube => self.ask_for_video(window, cx),
        }
    }

    /// The Open panel, for files of any kind.
    fn choose_files(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Insert".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update(cx, |c, cx| {
                    let at = c.view_middle();
                    c.place_paths(&paths, at, true, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let at = self.canvas_point(window.mouse_position());
        window.focus(&self.focus, cx);
        self.import_paths(paths, at, cx);
    }

    /// Adds `paths` in a row centred on `at`, as one undo step; those that
    /// land on a frame go in it.
    pub(crate) fn import_paths(&mut self, paths: &[PathBuf], at: P, cx: &mut Context<Self>) {
        self.place_paths(paths, at, false, cx);
    }

    /// Adds `paths` in a row centred on `at` (or, `free`, the free place
    /// nearest it, then brought into view), as one undo step; those that
    /// land on a frame go in it.
    fn place_paths(&mut self, paths: &[PathBuf], at: P, free: bool, cx: &mut Context<Self>) {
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
        let mut landed = None;
        if free && let Some(row) = elements.iter().map(geometry::element_rect).reduce(|a, b| a.union(&b)) {
            let spot = self.free_place(row, cx);
            for e in &mut elements {
                e.x += spot.x - row.x;
                e.y += spot.y - row.y;
            }
            landed = Some(spot);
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
            if let Some(spot) = landed {
                self.reveal(spot, cx);
            }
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
