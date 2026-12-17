//! Files onto the board, dropped from Finder, pasted or chosen from the +
//! menu: each becomes its element (footage, an image, a web page, a YouTube
//! video from a link saved as a file, or a file card) at a size that reads
//! at a glance. Files dropped together stand in columns round the pointer,
//! in view; pasted or chosen ones in a row centred where they land. The +
//! menu also takes a YouTube link.
use crate::{
    camera::Rect,
    canvas::Canvas,
    geometry::{self, P},
};
use gpui::*;
use pm_storyboard::{Document, Element, Id, Kind, Media, Op};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// A picture's or a clip's long side when it lands (canvas units), and the
/// gap between files dropped together.
const LONG: f64 = 480.;
const GAP: f64 = 24.;
/// Files dropped together shrink to fit the view, to half their size at
/// most, and keep this far in from its edges (screen points).
const LEAST_SCALE: f64 = 0.5;
const ROOM_MARGIN: f64 = 24.;
const PROBES: usize = 2;

const VIDEO: &[&str] = &["mov", "mp4", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "3gp", "mpg", "mpeg", "hevc"];
const PICTURE: &[&str] = &["png", "jpg", "jpeg", "gif", "heic", "heif", "webp", "tif", "tiff", "bmp", "avif", "psd"];
const PAGE: &[&str] = &["html", "htm"];

pub(crate) fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// The extensions of the files that can take the place of a `kind`'s file:
/// a clip's, a picture's, a page's; any file for a file card.
pub(crate) fn extensions_for(kind: &Kind) -> Option<&'static [&'static str]> {
    match kind {
        Kind::Footage(_) | Kind::Youtube(_) => Some(VIDEO),
        Kind::Image(_) => Some(PICTURE),
        Kind::Html(_) => Some(PAGE),
        _ => None,
    }
}

/// What a file card says a file at `path` is, from its extension.
pub(crate) fn file_kind(path: &Path) -> Option<String> {
    let ext = extension(path);
    (!ext.is_empty()).then(|| format!("{} file", ext.to_ascii_uppercase()))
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

/// Where files dropped together at `at` land, in drop order. One lands
/// centred on the drop, as it is. More stand in columns round the drop, as
/// on a moodboard: one width for all, at which they cover as much of the
/// board as at their own sizes, each file in its own shape, the first ones
/// across the top and each after under the shortest column. There are as
/// many columns as bring the block's shape nearest the room's; it shrinks
/// to fit the room (to [`LEAST_SCALE`] at most) and stays inside it when
/// it fits.
pub(crate) fn drop_columns(sizes: &[(f64, f64)], at: P, room: &Rect) -> Vec<Rect> {
    match sizes {
        [] => return Vec::new(),
        [(w, h)] => return vec![Rect::new((at.0 - w / 2.).round(), (at.1 - h / 2.).round(), *w, *h)],
        _ => {}
    }
    let area: f64 = sizes.iter().map(|(w, h)| w * h).sum();
    let width = (area / sizes.iter().map(|(w, h)| h / w).sum::<f64>()).sqrt();
    let heights: Vec<f64> = sizes.iter().map(|(w, h)| width * h / w).collect();
    let stack = |columns: usize| {
        let mut bottoms = vec![0f64; columns];
        let spots: Vec<(usize, f64)> = heights
            .iter()
            .map(|h| {
                let column = (0..columns).min_by(|a, b| bottoms[*a].total_cmp(&bottoms[*b])).unwrap_or(0);
                let top = bottoms[column];
                bottoms[column] += h + GAP;
                (column, top)
            })
            .collect();
        (spots, bottoms.into_iter().fold(0., f64::max) - GAP)
    };
    let span = |columns: usize| columns as f64 * (width + GAP) - GAP;
    let shape = if room.w > 0. && room.h > 0. { room.w / room.h } else { 1.6 };
    let wideness = |columns: usize| (span(columns) / stack(columns).1 / shape).ln();
    let mut columns = 1;
    while columns < sizes.len() && wideness(columns) < 0. {
        columns += 1;
    }
    if columns > 1 && -wideness(columns - 1) < wideness(columns) {
        columns -= 1;
    }
    let (spots, height) = stack(columns);
    let scale = (room.w / span(columns)).min(room.h / height).clamp(LEAST_SCALE, 1.);
    let origin = |at: f64, size: f64, from: f64, span: f64| {
        let centred = at - size / 2.;
        if size <= span { centred.clamp(from, from + span - size) } else { centred }
    };
    let left = origin(at.0, span(columns) * scale, room.x, room.w);
    let top = origin(at.1, height * scale, room.y, room.h);
    spots
        .into_iter()
        .zip(&heights)
        .map(|((column, y), h)| {
            let (x, y) = (left + column as f64 * (width + GAP) * scale, top + y * scale);
            let (l, t) = (x.round(), y.round());
            Rect::new(l, t, ((x + width * scale).round() - l).max(1.), ((y + h * scale).round() - t).max(1.))
        })
        .collect()
}

/// Where two boxes overlap, if they do.
fn overlap(a: &Rect, b: &Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, bottom) = (a.right().min(b.right()), a.bottom().min(b.bottom()));
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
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
        m.kind = file_kind(path);
        let kind = Kind::File(pm_storyboard::File { media: m });
        let size = kind.default_size();
        (kind, size)
    };
    Element::new(id, 0., 0., w, h, kind)
}

enum Placement {
    Drop { at: P, room: Rect },
    Row { at: P, free: bool },
}

struct Probe(&'static async_channel::Sender<()>);

impl Probe {
    async fn acquire() -> Self {
        static SLOTS: OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = OnceLock::new();
        let (send, recv) = SLOTS.get_or_init(|| {
            let slots = async_channel::bounded(PROBES);
            for _ in 0..PROBES {
                slots.0.try_send(()).unwrap();
            }
            slots
        });
        recv.recv().await.unwrap();
        Self(send)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

fn assign_ids(doc: &Document, elements: &mut [Element]) {
    let mut used = HashSet::new();
    for e in elements {
        let mut id = doc.fresh_id();
        while !used.insert(id) {
            id = doc.fresh_id();
        }
        e.id = id;
    }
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
                    c.read_paths(&paths, Placement::Row { at, free: true }, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        self.drop_files(paths, window.mouse_position(), window, cx);
    }

    /// Files dropped at `at` (window points), as a drop from Finder lands
    /// them: read off the main thread, then laid out round the drop (see
    /// [`drop_columns`]) and added as one undo step, selected.
    pub fn drop_files(&mut self, paths: &[PathBuf], at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let at = self.canvas_point(at);
        window.focus(&self.focus, cx);
        let room = self.drop_room(at, cx);
        self.read_paths(paths, Placement::Drop { at, room }, cx);
    }

    fn read_paths(&mut self, paths: &[PathBuf], placement: Placement, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        // What a browser handed over (a link's shortcut, a promised file)
        // lives only as long as its lease: held until the board has read it.
        let received = gpui_macos::ReceivedDrop::for_paths(paths);
        let reads: Vec<Task<Element>> = paths
            .iter()
            .map(|path| {
                let path = path.clone();
                cx.background_executor().spawn(async move {
                    let _probe = Probe::acquire().await;
                    objc2::rc::autoreleasepool(|_| element_for(&path, Id::random()))
                })
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let mut elements = Vec::with_capacity(reads.len());
            for read in reads {
                elements.push(read.await);
            }
            drop(received);
            let _ = this.update(cx, |c, cx| match placement {
                Placement::Drop { at, room } => c.land_dropped(elements, at, &room, cx),
                Placement::Row { at, free } => c.land_row(elements, at, free, cx),
            });
        })
        .detach();
    }

    /// Where files dropped at `at` are laid out: the part of the view no bar
    /// covers, a margin in from its edges, or as much of the frame they land
    /// in as is in it.
    fn drop_room(&self, at: P, cx: &App) -> Rect {
        let view = self.uncovered().inset(ROOM_MARGIN / self.camera.zoom.max(1e-6));
        let doc = self.board.read(cx).doc();
        let frame = geometry::frame_under(doc, &Rect::new(at.0, at.1, 0., 0.), &[])
            .and_then(|id| doc.element(id))
            .map(|f| geometry::element_rect(f).inset(GAP));
        match frame {
            Some(frame) => overlap(&frame, &view).unwrap_or(frame),
            None => view,
        }
    }

    /// Lays dropped `elements` out round `at` in `room` and adds them as
    /// one undo step, selected; those that land on a frame go in it.
    fn land_dropped(&mut self, mut elements: Vec<Element>, at: P, room: &Rect, cx: &mut Context<Self>) {
        let sizes: Vec<(f64, f64)> = elements.iter().map(|e| (e.w, e.h)).collect();
        let doc = self.board.read(cx).doc();
        assign_ids(doc, &mut elements);
        for (e, r) in elements.iter_mut().zip(drop_columns(&sizes, at, room)) {
            (e.x, e.y, e.w, e.h) = (r.x, r.y, r.w, r.h);
        }
        let ids: Vec<Id> = elements.iter().map(|e| e.id).collect();
        let into: Vec<Op> = elements
            .iter()
            .filter_map(|e| {
                geometry::frame_under(doc, &geometry::element_rect(e), &[])
                    .map(|frame| Op::Frame { ids: vec![e.id], frame: Some(frame) })
            })
            .collect();
        let mut ops: Vec<Op> = elements.into_iter().map(|element| Op::Add { element, index: None }).collect();
        ops.extend(into);
        self.seal(cx);
        if self.apply(ops, None, cx).is_some() {
            self.selected = ids;
            self.set_tool(crate::tool::Tool::Select, cx);
        }
        cx.notify();
    }

    /// Adds `paths` in a row centred on `at`, as one undo step; those that
    /// land on a frame go in it.
    pub(crate) fn import_paths(&mut self, paths: &[PathBuf], at: P, cx: &mut Context<Self>) {
        self.read_paths(paths, Placement::Row { at, free: false }, cx);
    }

    /// Adds probed elements in a row centred on `at` (or, `free`, the free place
    /// nearest it, then brought into view), as one undo step; those that
    /// land on a frame go in it.
    fn land_row(&mut self, mut elements: Vec<Element>, at: P, free: bool, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).shared();
        assign_ids(&doc, &mut elements);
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
    fn concurrent_imports_wait_for_a_probe_slot() {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };

        let mut cx = Context::from_waker(Waker::noop());
        let slots: Vec<_> = (0..PROBES).map(|_| {
            let Poll::Ready(slot) = pin!(Probe::acquire()).poll(&mut cx) else { panic!("a probe slot should be free") };
            slot
        }).collect();
        let mut next = pin!(Probe::acquire());
        assert!(next.as_mut().poll(&mut cx).is_pending());
        drop(slots);
        assert!(next.poll(&mut cx).is_ready());
    }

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

    fn around(tiles: &[Rect]) -> Rect {
        tiles.iter().skip(1).fold(tiles[0], |a, b| a.union(b))
    }

    fn apart(tiles: &[Rect]) -> bool {
        tiles.iter().enumerate().all(|(i, a)| tiles[i + 1..].iter().all(|b| !a.intersects(b)))
    }

    fn within(tile: &Rect, room: &Rect) -> bool {
        tile.x >= room.x - 0.5
            && tile.y >= room.y - 0.5
            && tile.right() <= room.right() + 0.5
            && tile.bottom() <= room.bottom() + 0.5
    }

    #[test]
    fn one_dropped_file_lands_centred_on_the_drop_as_it_is() {
        let room = Rect::new(0., 0., 1392., 744.);
        assert_eq!(drop_columns(&[(480., 270.)], (100., 50.), &room), [Rect::new(-140., -85., 480., 270.)]);
        assert!(drop_columns(&[], (0., 0.), &room).is_empty());
    }

    #[test]
    fn files_dropped_together_stand_in_columns_in_view_round_the_drop() {
        // Ten 16:9 stills dropped at 100 % in the middle of a 1440 × 900 view.
        let room = Rect::new(24., 24., 1392., 744.);
        let tiles = drop_columns(&[(480., 270.); 10], (720., 396.), &room);
        assert_eq!(tiles.len(), 10);
        assert!(tiles.iter().all(|t| within(t, &room)), "{tiles:?}");
        assert!(apart(&tiles));
        assert!(tiles.iter().all(|t| (t.w / t.h - 16. / 9.).abs() < 0.02 && t.w < 480.));
        let rows: Vec<f64> = tiles.iter().map(|t| t.y).fold(Vec::new(), |mut rows, y| {
            if !rows.contains(&y) {
                rows.push(y);
            }
            rows
        });
        assert!((2..=4).contains(&rows.len()), "{rows:?}");
        let group = around(&tiles);
        assert!((group.x + group.w / 2. - 720.).abs() <= 1. && (group.y + group.h / 2. - 396.).abs() <= 1.);
        let mut reading = tiles.clone();
        reading.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        assert_eq!(reading, tiles, "files of one shape read in drop order, row by row");
    }

    #[test]
    fn a_drop_by_the_edge_stays_in_view_and_a_crowd_shrinks_only_to_half() {
        let room = Rect::new(0., 0., 1000., 600.);
        let tiles = drop_columns(&[(480., 270.); 4], (990., 590.), &room);
        assert!(tiles.iter().all(|t| within(t, &room)) && apart(&tiles), "{tiles:?}");
        let crowd = drop_columns(&[(480., 270.); 60], (500., 300.), &room);
        assert!(apart(&crowd) && crowd.iter().all(|t| t.w == 240. && t.h == 135.));
        let group = around(&crowd);
        assert!((group.x + group.w / 2. - 500.).abs() <= 1. && (group.y + group.h / 2. - 300.).abs() <= 1.);
        // Zoomed out, the room is wide: files keep their size, in a block.
        let wide = drop_columns(&[(480., 270.); 10], (0., 0.), &Rect::new(-6000., -3700., 12000., 7400.));
        assert!(wide.iter().all(|t| t.w == 480.) && around(&wide).w < 4. * 504.);
    }

    #[test]
    fn mixed_files_share_one_width_and_stack_tight_in_their_own_shapes() {
        let sizes = [(480., 270.), (270., 480.), (480., 480.), (240., 240.), (480., 300.), (360., 480.)];
        let room = Rect::new(0., 0., 1200., 700.);
        let tiles = drop_columns(&sizes, (600., 350.), &room);
        assert!(apart(&tiles) && tiles.iter().all(|t| within(t, &room)), "{tiles:?}");
        for (t, s) in tiles.iter().zip(sizes) {
            assert!((t.w / t.h - s.0 / s.1).abs() < 0.02, "{t:?} {s:?}");
            assert!((t.w - tiles[0].w).abs() <= 1., "{t:?}");
        }
        // The width at which they cover as much as at their own sizes,
        // shrunk to fit.
        let area: f64 = sizes.iter().map(|(w, h)| w * h).sum();
        let width = (area / sizes.iter().map(|(w, h)| h / w).sum::<f64>()).sqrt();
        assert!((LEAST_SCALE..=1.).contains(&(tiles[0].w / width)), "{} of {width}", tiles[0].w);
        // The first ones read across the top in drop order; each after goes
        // under the shortest column, a gap below the tile above it.
        let gap = tiles[1].x - tiles[0].right();
        let top: Vec<&Rect> = tiles.iter().filter(|t| (t.y - tiles[0].y).abs() <= 1.).collect();
        assert!(top.len() >= 2 && top.windows(2).all(|p| p[0].x < p[1].x), "{top:?}");
        assert_eq!(tiles[top.len()].x, tiles[0].x, "the next goes under the 16:9 file, the shortest column");
        for t in &tiles[top.len()..] {
            let above =
                tiles.iter().filter(|a| a.x == t.x && a.bottom() <= t.y).map(|a| a.bottom()).fold(f64::MIN, f64::max);
            assert!((t.y - above - gap).abs() <= 1., "{t:?} sits {} below", t.y - above);
        }
    }
}
