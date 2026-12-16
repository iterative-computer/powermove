//! Copying and pasting. The pasteboard carries the elements as JSON, with
//! their words as plain text for other apps; a paste lands them under the
//! pointer with fresh ids, arrows between them re-pointed and frames
//! keeping their elements. Text pastes as a text element, a YouTube link as
//! the video, files as their elements, and a picture as an image saved with
//! the storyboard.
use crate::{
    canvas::{Canvas, CanvasEvent},
    geometry::{self, P},
    input::frame_membership,
    theme,
};
use gpui::*;
use pm_storyboard::{Document, Element, End, Id, Kind, Media, Op};
use std::collections::HashMap;

/// What the pasteboard's metadata says it holds.
const KIND: &str = "powermove.storyboard/elements";
/// How far ⌘D puts copies from what they copy (canvas units).
const DUPLICATE_OFFSET: f64 = 24.;

/// The video a pasted YouTube `link` makes, in the place `free` finds
/// for it near `at`.
fn pasted_video(link: &str, id: Id, at: P, free: impl FnOnce(crate::camera::Rect) -> crate::camera::Rect) -> Option<Element> {
    let mut video = crate::youtube::element_for(link, id, at)?;
    let spot = free(geometry::element_rect(&video));
    (video.x, video.y) = (spot.x, spot.y);
    Some(video)
}

/// The elements `ids` stand for, back to front; a frame brings its own.
fn gather(doc: &Document, ids: &[Id]) -> Vec<Element> {
    doc.elements()
        .iter()
        .filter(|e| ids.contains(&e.id) || e.frame.is_some_and(|f| ids.contains(&f)))
        .cloned()
        .collect()
}

/// Ops that add copies of `elements` moved by `offset`, with ids no one
/// uses. Arrows between copies point at the copies; an arrow tied to an
/// element that is neither copied nor on `doc` is left out. A copy keeps
/// its frame when the frame is copied too, or when it stays put.
fn add_copies(doc: &Document, elements: &[Element], offset: (f64, f64)) -> Vec<Op> {
    let mut fresh: HashMap<Id, Id> = HashMap::new();
    for e in elements {
        let mut id = doc.fresh_id();
        while fresh.values().any(|v| *v == id) {
            id = doc.fresh_id();
        }
        fresh.insert(e.id, id);
    }
    let stays = offset == (0., 0.);
    let mut frames = Vec::new();
    let mut rest = Vec::new();
    'each: for e in elements {
        let mut c = e.clone();
        c.id = fresh[&e.id];
        c.x += offset.0;
        c.y += offset.1;
        c.frame = match e.frame {
            Some(f) if fresh.contains_key(&f) => Some(fresh[&f]),
            Some(f) if stays && doc.element(f).is_some() => Some(f),
            _ => None,
        };
        if let Kind::Arrow(a) = &mut c.kind {
            for end in [&mut a.from, &mut a.to] {
                match end {
                    End::Element { element, .. } => match fresh.get(element) {
                        Some(n) => *element = *n,
                        None if doc.element(*element).is_some() => {}
                        None => continue 'each,
                    },
                    End::Point { x, y, .. } => {
                        *x += offset.0;
                        *y += offset.1;
                    }
                }
            }
        }
        if c.is_frame() {
            frames.push(Op::Add { element: c, index: Some(0) });
        } else {
            rest.push(Op::Add { element: c, index: None });
        }
    }
    frames.extend(rest);
    frames
}

/// Copies of `ids` (frames with their elements) moved by `offset`.
pub(crate) fn copies(doc: &Document, ids: &[Id], offset: (f64, f64)) -> Vec<Op> {
    add_copies(doc, &gather(doc, ids), offset)
}

/// The words of `elements`, for apps that read only text.
fn words(elements: &[Element]) -> String {
    let parts: Vec<String> = elements
        .iter()
        .filter_map(|e| match &e.kind {
            Kind::Text(k) => Some(k.text.clone()),
            Kind::Note(k) => Some(k.text.clone()),
            Kind::Shape(k) => k.text.clone(),
            Kind::Frame(k) => Some(k.title.clone()),
            Kind::Youtube(k) => Some(k.url.clone()),
            Kind::Footage(k) => Some(k.media.path.clone()),
            Kind::Image(k) => Some(k.media.path.clone()),
            Kind::Html(k) => Some(k.media.path.clone()),
            Kind::File(k) => Some(k.media.path.clone()),
            _ => None,
        })
        .filter(|s| !s.trim().is_empty())
        .collect();
    if parts.is_empty() { "Powermove Storyboard elements".into() } else { parts.join("\n\n") }
}

/// The new ids among `ops` that are not inside another copy's frame.
fn added_tops(ops: &[Op]) -> Vec<Id> {
    let added: Vec<Id> = ops.iter().filter_map(|op| if let Op::Add { element, .. } = op { Some(element.id) } else { None }).collect();
    ops.iter()
        .filter_map(|op| match op {
            Op::Add { element, .. } if !element.frame.is_some_and(|f| added.contains(&f)) => Some(element.id),
            _ => None,
        })
        .collect()
}

impl Canvas {
    /// Where a paste lands: under the pointer when it is over the board,
    /// else the view's centre.
    fn paste_point(&self, window: &Window) -> P {
        let at = window.mouse_position();
        if self.bounds.contains(&at) {
            self.canvas_point(at)
        } else {
            self.view_middle()
        }
    }

    /// Adds copies made by `ops` as one undo step, puts each that landed
    /// on a frame in it, and selects them.
    pub(crate) fn add_and_select(&mut self, ops: Vec<Op>, cx: &mut Context<Self>) {
        if ops.is_empty() {
            return;
        }
        let tops = added_tops(&ops);
        self.gestures += 1;
        let key = format!("paste-{}", self.gestures);
        self.seal(cx);
        if self.apply(ops, Some(&key), cx).is_none() {
            return;
        }
        let doc = self.board.read(cx).doc();
        let landing = geometry::union(doc, &tops).and_then(|r| geometry::frame_under(doc, &r, &tops));
        let into = frame_membership(doc, &tops, landing);
        if !into.is_empty() {
            self.apply(into, Some(&key), cx);
        }
        self.seal(cx);
        self.selected = tops;
        cx.notify();
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let elements = gather(self.board.read(cx).doc(), &self.selected);
        if elements.is_empty() {
            return;
        }
        let meta = serde_json::json!({ "kind": KIND, "elements": elements });
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(words(&elements), meta));
    }

    pub fn cut(&mut self, cx: &mut Context<Self>) {
        self.copy(cx);
        self.delete_selection(cx);
    }

    /// Copies of the selection, a step down and right.
    pub fn duplicate(&mut self, cx: &mut Context<Self>) {
        let ops = copies(self.board.read(cx).doc(), &self.selected, (DUPLICATE_OFFSET, DUPLICATE_OFFSET));
        self.add_and_select(ops, cx);
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        let at = self.paste_point(window);
        for entry in item.entries() {
            match entry {
                ClipboardEntry::String(s) => {
                    let ours = s
                        .metadata_json::<serde_json::Value>()
                        .filter(|m| m.get("kind").and_then(|k| k.as_str()) == Some(KIND))
                        .and_then(|m| serde_json::from_value::<Vec<Element>>(m.get("elements")?.clone()).ok());
                    match ours {
                        Some(elements) => self.paste_elements(&elements, at, cx),
                        None => self.paste_text(s.text(), at, window, cx),
                    }
                    return;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.import_paths(paths.paths(), at, cx);
                    return;
                }
                ClipboardEntry::Image(image) => {
                    self.paste_image(image, at, cx);
                    return;
                }
            }
        }
    }

    /// Elements from a pasteboard, their middle under `at`.
    fn paste_elements(&mut self, elements: &[Element], at: P, cx: &mut Context<Self>) {
        let Some(first) = elements.first() else { return };
        let r = elements.iter().skip(1).fold(geometry::element_rect(first), |r, e| r.union(&geometry::element_rect(e)));
        let offset = (at.0 - (r.x + r.w / 2.), at.1 - (r.y + r.h / 2.));
        let ops = add_copies(self.board.read(cx).doc(), elements, offset);
        self.add_and_select(ops, cx);
    }

    /// Words from another app: a YouTube link becomes the video, in the
    /// free place nearest the paste as Insert ▸ YouTube Video puts it (a
    /// new video never lands on the work there), anything else a text
    /// element.
    fn paste_text(&mut self, text: &str, at: P, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let id = self.board.read(cx).doc().fresh_id();
        let element = if let Some(video) = pasted_video(text, id, at, |want| self.free_place(want, cx)) {
            video
        } else {
            let k = pm_storyboard::Text { text: text.to_owned(), ..Default::default() };
            let w = theme::TEXT_WIDTH;
            let h = crate::edit::text_height(&k.text, k.size, k.weight, w, window, cx);
            Element::new(id, at.0 - w / 2., at.1 - h / 2., w, h, Kind::Text(k))
        };
        self.add_and_select(vec![Op::Add { element, index: None }], cx);
    }

    /// A picture from the pasteboard, saved beside the storyboard.
    fn paste_image(&mut self, image: &Image, at: P, cx: &mut Context<Self>) {
        let ext = match image.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
            ImageFormat::Tiff => "tiff",
            ImageFormat::Bmp => "bmp",
            ImageFormat::Svg => "svg",
            _ => "png",
        };
        let board = self.board.read(cx);
        let folder = crate::import::media_folder(board.path(), board.name());
        let id = board.doc().fresh_id();
        let path = folder.join(format!("Pasted {id}.{ext}"));
        if let Err(e) = std::fs::create_dir_all(&folder).and_then(|_| std::fs::write(&path, &image.bytes)) {
            cx.emit(CanvasEvent::Notice(format!("The picture couldn't be saved: {e}")));
            return;
        }
        let size = crate::import::picture_size(&path);
        let (w, h) = crate::import::fit(size);
        let mut media = Media::new(path.to_string_lossy());
        media.width = size.map(|s| s.0);
        media.height = size.map(|s| s.1);
        media.size = Some(image.bytes.len() as u64);
        let kind = Kind::Image(pm_storyboard::Image { media, generated: None });
        let element = Element::new(id, at.0 - w / 2., at.1 - h / 2., w, h, kind);
        self.add_and_select(vec![Op::Add { element, index: None }], cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use pm_storyboard::{Arrow, ArrowStyle, Note};

    fn board() -> (Document, Id, Id, Id, Id) {
        let mut doc = Document::new("t");
        let frame = doc.fresh_id();
        doc.apply(&[Op::Add { element: Element::new(frame, 0., 0., 400., 400., Kind::Frame(Default::default())), index: Some(0) }]).unwrap();
        let a = doc.fresh_id();
        let mut note = Element::new(a, 10., 10., 100., 100., Kind::Note(Note::default()));
        note.frame = Some(frame);
        doc.apply(&[Op::Add { element: note, index: None }]).unwrap();
        let b = doc.fresh_id();
        doc.apply(&[Op::Add { element: Element::new(b, 600., 0., 100., 100., Kind::Note(Note::default())), index: None }]).unwrap();
        let arrow = doc.fresh_id();
        let k = Kind::Arrow(Arrow { from: End::element(a), to: End::element(b), style: ArrowStyle::Curved, label: None, color: None });
        doc.apply(&[Op::Add { element: Element::new(arrow, 0., 0., 0., 0., k), index: None }]).unwrap();
        (doc, frame, a, b, arrow)
    }

    #[test]
    fn a_pasted_youtube_link_lands_clear_of_the_work_under_the_paste() {
        let mut doc = Document::new("Media Kinds");
        let frame = doc.fresh_id();
        doc.apply(&[Op::Add { element: Element::new(frame, -40., -80., 1640., 1000., Kind::Frame(Default::default())), index: None }]).unwrap();
        for (x, y) in [(0., 0.), (520., 0.), (1040., 0.), (521., 330.), (781., 330.)] {
            let mut card = Element::new(doc.fresh_id(), x, y, 240., 240., Kind::Note(Note::default()));
            card.frame = Some(frame);
            doc.apply(&[Op::Add { element: card, index: None }]).unwrap();
        }
        let id = doc.fresh_id();
        let link = "https://www.youtube.com/watch?v=SkVqJ1SGeL0";
        // Pasted with the pointer off the board: the view's middle, over the
        // two cards in the frame's middle row.
        let free = |want: crate::camera::Rect| geometry::rect(pm_storyboard::geometry::free_place(&doc, geometry::krect(&want), &[]));
        let video = pasted_video(link, id, (780., 420.), free).expect("a YouTube link makes a video");
        assert!(matches!(video.kind, Kind::Youtube(_)));
        assert_eq!((video.w, video.h), (480., 270.));
        let placed = geometry::element_rect(&video);
        for e in doc.elements().iter().filter(|e| !e.is_frame()) {
            assert!(!placed.intersects(&geometry::element_rect(e)), "the video covers {}", e.id);
        }
        assert!(pasted_video("not a link", id, (0., 0.), |r| r).is_none());
    }

    #[test]
    fn copying_a_frame_brings_its_elements_and_repoints_arrows() {
        let (mut doc, frame, a, b, arrow) = board();
        let ops = copies(&doc, &[frame, b, arrow], (1000., 0.));
        assert_eq!(ops.len(), 4);
        let Op::Add { element: f, .. } = &ops[0] else { panic!() };
        assert!(f.is_frame() && f.id != frame && f.x == 1000.);
        let new_note = ops.iter().find_map(|op| match op {
            Op::Add { element, .. } if element.frame == Some(f.id) => Some(element.id),
            _ => None,
        });
        assert!(new_note.is_some_and(|id| id != a));
        let arrow_copy = ops.iter().find_map(|op| match op {
            Op::Add { element, .. } if element.is_arrow() => Some(element.clone()),
            _ => None,
        });
        let Some(Kind::Arrow(k)) = arrow_copy.map(|e| e.kind) else { panic!() };
        assert_eq!(k.from.attached(), new_note);
        assert_ne!(k.to.attached(), Some(b));
        doc.apply(&ops).unwrap();
        assert_eq!(doc.elements().len(), 8);
    }

    #[test]
    fn a_copy_in_place_keeps_its_frame_and_a_moved_one_leaves_it() {
        let (doc, frame, a, ..) = board();
        let Op::Add { element, .. } = &copies(&doc, &[a], (0., 0.))[0] else { panic!() };
        assert_eq!(element.frame, Some(frame));
        let Op::Add { element, .. } = &copies(&doc, &[a], (900., 0.))[0] else { panic!() };
        assert_eq!(element.frame, None);
    }

    #[test]
    fn an_arrow_to_an_element_from_elsewhere_is_left_out() {
        let (doc, _, a, b, arrow) = board();
        let elements = gather(&doc, &[a, arrow]);
        let other = Document::new("other");
        let ops = add_copies(&other, &elements, (0., 0.));
        assert_eq!(ops.len(), 1);
        let _ = b;
    }
}
