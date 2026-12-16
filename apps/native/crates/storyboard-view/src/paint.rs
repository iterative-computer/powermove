//! The board in GPUI's scene. Frames are painted first and every other
//! element after them, back to front, each culled to the view and drawn
//! straight into the scene with no layout. The overlay the tools need goes
//! on top at sizes that stay the same on screen at any zoom: selection,
//! handles, hover, the marquee, guides, frame titles, arrow ends and
//! magnets, comment pins and whatever is being drawn.
use crate::{
    camera::{Camera, Rect},
    geometry,
    media::{MediaCache, Shown, Source},
    theme,
    youtube::{Downloads, Fetch},
};
use gpui::*;
use pm_storyboard::{
    Anchor, Color, Comment, Document, Element, Fill, Id, Kind, NoteColor, ShapeKind, Side, Weight,
    freehand,
    geometry::{self as model, ArrowPath, Axis, Guide},
    kurbo::{self, ParamCurve, ParamCurveArclen, PathSeg},
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

/// One paint of the board: the document, the camera, and where the canvas
/// stands in the window.
pub struct Scene<'a> {
    pub doc: &'a Document,
    /// The board's version, for what a canvas keeps from one paint to the
    /// next ([`Titles`]); none for a paint that keeps nothing (a picture
    /// for an agent).
    pub version: Option<u64>,
    pub camera: Camera,
    pub origin: Point<Pixels>,
    pub size: Size<Pixels>,
}

impl Scene<'_> {
    pub fn zoom(&self) -> f64 {
        self.camera.zoom
    }
    pub fn width(&self) -> f64 {
        f64::from(f32::from(self.size.width))
    }
    pub fn height(&self) -> f64 {
        f64::from(f32::from(self.size.height))
    }
    /// The canvas the view shows, with `margin` screen points all round.
    pub fn view(&self, margin: f64) -> Rect {
        let v = self.camera.visible(self.width(), self.height());
        let m = margin / self.zoom();
        Rect::new(v.x - m, v.y - m, v.w + 2. * m, v.h + 2. * m)
    }
    /// A canvas point in the window.
    pub fn point(&self, x: f64, y: f64) -> Point<Pixels> {
        let (sx, sy) = self.camera.to_screen(x, y);
        point(self.origin.x + px(sx as f32), self.origin.y + px(sy as f32))
    }
    fn kpoint(&self, p: kurbo::Point) -> Point<Pixels> {
        self.point(p.x, p.y)
    }
    /// A canvas rectangle in the window.
    pub fn bounds(&self, r: &Rect) -> Bounds<Pixels> {
        let s = self.camera.rect_to_screen(r);
        Bounds::new(
            point(self.origin.x + px(s.x as f32), self.origin.y + px(s.y as f32)),
            size(px(s.w as f32), px(s.h as f32)),
        )
    }
    /// A length in canvas units, on screen.
    pub fn len(&self, canvas: f64) -> f32 {
        (canvas * self.zoom()) as f32
    }
    pub fn whole(&self) -> Bounds<Pixels> {
        Bounds::new(self.origin, self.size)
    }
}

/// Something being drawn that is not on the board yet.
#[derive(Clone, Debug)]
pub enum Draft {
    /// A frame, shape or note being dragged out.
    Box(DraftBox, Rect),
    /// An arrow on its way to its second end.
    Arrow(ArrowPath),
    /// A stroke under the pen: its outline (canvas units) and colour.
    Stroke(Vec<kurbo::Point>, Color),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DraftBox {
    Frame,
    Shape(ShapeKind),
    Note,
}

/// What the tools want drawn over the board this frame.
#[derive(Default)]
pub struct Look<'a> {
    pub selected: &'a [Id],
    /// An element whose text a native editor shows (its own is not drawn).
    pub editing: Option<Id>,
    /// The frame the dragged elements would land in.
    pub drop_frame: Option<Id>,
    /// The element under the pointer and its outline's strength (0–1, fading).
    pub hover: Option<(Id, f32)>,
    /// A frame whose AI button is under the pointer.
    pub sparkle_hover: Option<Id>,
    /// A tile's Locate… or Try Again under the pointer.
    pub fix_hover: Option<(Id, Fix)>,
    pub marquee: Option<Rect>,
    pub guides: &'a [Guide],
    pub draft: Option<&'a Draft>,
    /// The element showing its side magnets (the arrow tool over it), and
    /// the side the pointer is nearest.
    pub magnets: Option<(Id, Option<Side>)>,
    /// The element an arrow end being dragged would attach to.
    pub bind: Option<Id>,
    /// Comment threads to pin, and the one open.
    pub comments: bool,
    pub open_comment: Option<Id>,
    /// Resolved threads show their pins too.
    pub show_resolved: bool,
    /// The pin of a comment being written (where it goes) and its author.
    pub new_pin: Option<(&'a Anchor, &'a str)>,
    /// Footage playing now.
    pub playing: &'a [Id],
    /// The clip the person listens to.
    pub heard: Option<Id>,
    /// The clip being skimmed, and how far across it the pointer is (0–1).
    pub skim: Option<(Id, f64)>,
    /// The HTML page in use, under its live web view.
    pub live: Option<Id>,
    /// YouTube videos being downloaded, or whose download failed.
    pub downloads: Option<&'a Downloads>,
    /// Whether the empty board's hint shows.
    pub hint: bool,
}

/// Outlines of sketch strokes (canvas units, element-local), kept until the
/// strokes change.
#[derive(Default)]
pub struct Sketches {
    outlines: HashMap<Id, (u64, Arc<Vec<Vec<kurbo::Point>>>)>,
}

impl Sketches {
    fn outlines(&mut self, e: &Element, strokes: &[pm_storyboard::Stroke]) -> Arc<Vec<Vec<kurbo::Point>>> {
        let key = fingerprint(e, strokes);
        if let Some((k, outlines)) = self.outlines.get(&e.id)
            && *k == key
        {
            return outlines.clone();
        }
        let outlines = Arc::new(
            strokes
                .iter()
                .map(|s| freehand::outline(&s.points, &freehand::Options::stored(s.width)))
                .collect::<Vec<_>>(),
        );
        self.outlines.insert(e.id, (key, outlines.clone()));
        outlines
    }

    /// Forgets sketches no longer on the board.
    pub fn retain(&mut self, doc: &Document) {
        self.outlines.retain(|id, _| doc.element(*id).is_some());
    }
}

/// A fingerprint of everything a sketch's outlines are drawn from: its box,
/// and each stroke's width and every point with its pressure, so an edit to
/// any of them (an agent moving one point in the middle) draws it anew. Any
/// one number changed changes it. Taken for every sketch in view every
/// frame, it mixes each point's numbers into one and folds that in with
/// FxHash's step rather than SipHash: a fraction of a percent of what the
/// same frame spends tessellating the sketch.
fn fingerprint(e: &Element, strokes: &[pm_storyboard::Stroke]) -> u64 {
    let mut key = 0u64;
    let mut fold = |v: u64| key = (key.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    fold(e.w.to_bits());
    fold(e.h.to_bits());
    for s in strokes {
        fold(s.width.to_bits());
        fold(s.points.len() as u64);
        for [x, y, pressure] in &s.points {
            fold(x.to_bits() ^ y.to_bits().rotate_left(21) ^ pressure.to_bits().rotate_left(42));
        }
    }
    key
}

/// What the paint found out, for the canvas to act on after it.
#[derive(Default)]
pub struct Painted {
    /// Pictures still on their way: the file and the long edge asked for.
    pub decode: Vec<(PathBuf, u32)>,
    /// Footage on screen, for the canvas to play.
    pub footage: Vec<Clip>,
    /// Where each selected or hovered frame's AI button stands.
    pub sparkles: Vec<(Id, Bounds<Pixels>)>,
    /// Where each comment pin stands.
    pub pins: Vec<(Id, Bounds<Pixels>)>,
    /// Where each Locate… and Try Again of a tile whose file couldn't be
    /// shown stands.
    pub fixes: Vec<(Id, Fix, Bounds<Pixels>)>,
    /// Where the HTML page in use stands, while it is on screen.
    pub live: Option<Bounds<Pixels>>,
    /// HTML pages drawn as a card (no picture of them yet): their corners
    /// are the card's.
    pub cards: Vec<Id>,
    /// Where the selection's corner handles stand.
    pub handles: Vec<(model::Corner, Point<Pixels>)>,
}

/// A clip on screen.
#[derive(Clone, Debug)]
pub struct Clip {
    pub id: Id,
    pub path: PathBuf,
    /// Its area on screen, square points.
    pub area: f64,
    /// Its long edge on screen, device pixels.
    pub drawn: f64,
    /// The in and out points, seconds.
    pub range: Option<(f64, f64)>,
    /// Wide enough on screen to play by itself (and to carry its badges).
    pub wide: bool,
}

/// What a tile whose file couldn't be shown offers: to find the file, or
/// to read it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    Locate,
    TryAgain,
}

impl Fix {
    pub const ALL: [Fix; 2] = [Fix::Locate, Fix::TryAgain];

    pub fn title(self) -> &'static str {
        match self {
            Fix::Locate => "Locate…",
            Fix::TryAgain => "Try Again",
        }
    }
}

/// Paints the board's elements.
pub fn board(
    scene: &Scene<'_>,
    look: &Look<'_>,
    media: &mut MediaCache,
    sketches: &mut Sketches,
    painted: &mut Painted,
    window: &mut Window,
    cx: &mut App,
) {
    let view = scene.view(16.);
    let doc = scene.doc;
    for e in doc.elements().iter().filter(|e| e.is_frame()) {
        if geometry::bounds(e).intersects(&view) {
            frame(scene, look, e, window);
        }
    }
    let scale = window.scale_factor() as f64;
    let at = on_screen();
    for e in doc.elements().iter().filter(|e| !e.is_frame()) {
        if !geometry::bounds(e).intersects(&view) {
            continue;
        }
        let b = scene.bounds(&geometry::element_rect(e));
        let device = (f64::from(f32::from(b.size.width)) * scale, f64::from(f32::from(b.size.height)) * scale);
        let drawn = device.0.max(device.1);
        match &e.kind {
            Kind::Footage(k) => {
                let range = k.out_point.map(|out| (k.in_point.unwrap_or(0.), out));
                let poster = k.poster.or(k.in_point).unwrap_or(0.);
                let path = Path::new(&k.media.path);
                let rest = Source::Poster(path.to_path_buf(), poster);
                clip(look, media, at, e.id, path, &rest, range, b, drawn, painted, window, cx);
            }
            Kind::Image(k) => {
                let shown = media.still(e.id, &Source::Image(PathBuf::from(&k.media.path)), drawn);
                tile(b, shown.as_ref(), window);
                if shown.is_none() && let Some(sentence) = media.failure(e.id) {
                    missing(b, e.id, &sentence, media.failure_symbol(e.id), look, painted, window, cx);
                }
            }
            Kind::Youtube(k) => match k.media.as_ref().filter(|_| k.download == pm_storyboard::Download::Ready) {
                Some(m) => {
                    let path = Path::new(&m.path);
                    let rest = k.thumbnail.as_ref().map_or_else(
                        || Source::Poster(path.to_path_buf(), 0.),
                        |t| Source::Image(PathBuf::from(t)),
                    );
                    clip(look, media, at, e.id, path, &rest, None, b, drawn, painted, window, cx);
                    let resting = !look.playing.contains(&e.id) && look.skim.is_none_or(|(id, _)| id != e.id);
                    if resting {
                        caption(b, youtube_title(k), None, window, cx);
                    }
                }
                None => {
                    let shown = k
                        .thumbnail
                        .as_deref()
                        .and_then(|p| media.still(e.id, &Source::Image(PathBuf::from(p)), drawn));
                    tile(b, shown.as_ref(), window);
                    let fetch = look.downloads.zip(crate::youtube::video_of(k)).and_then(|(d, v)| d.get(&v));
                    youtube_status(b, k, fetch, window, cx);
                }
            },
            Kind::Html(k) => {
                let viewport = (k.viewport.w.round().max(1.) as u32, k.viewport.h.round().max(1.) as u32);
                let source = Source::Page(PathBuf::from(&k.media.path), viewport);
                let shown = media.still(e.id, &source, drawn);
                if look.live == Some(e.id) {
                    // The page in use lies over its picture, which is all
                    // its edges can show and is there when it closes.
                    painted.live = Some(b);
                    tile(b, shown.as_ref(), window);
                } else {
                    match shown {
                        Some(shown) => tile(b, Some(&shown), window),
                        None => {
                            painted.cards.push(e.id);
                            card(scene, b, "globe", k.media.file_name(), "Web page", None, window, cx);
                            if let Some(sentence) = media.failure(e.id) {
                                trouble(b, &sentence, window, cx);
                            }
                        }
                    }
                }
            }
            Kind::File(k) => {
                let kind = k.media.kind.as_deref().unwrap_or("File");
                let well = picture_well(scene, b);
                let long = f64::from(f32::from(well.size.width).max(f32::from(well.size.height))) * scale;
                let shown = media.still(e.id, &Source::File(PathBuf::from(&k.media.path)), long);
                card(scene, b, "doc", k.media.file_name(), kind, shown.as_ref(), window, cx);
            }
            Kind::Text(k) => words(scene, e, &k.text, window, cx),
            Kind::Note(k) => note(scene, e, b, &k.text, k.color, window, cx),
            Kind::Shape(k) => shape(scene, e, b, k, window, cx),
            Kind::Sketch(k) => {
                let outlines = sketches.outlines(e, &k.strokes);
                for (stroke, outline) in k.strokes.iter().zip(outlines.iter()) {
                    let color = theme::hex(stroke.color.0, theme::SKETCH_ALPHA);
                    polygon(scene, outline, (e.x, e.y), color, window);
                }
            }
            Kind::Arrow(k) => {
                if let Some(path) = model::arrow_path(doc, e) {
                    let selected = look.selected.contains(&e.id);
                    let color = if selected {
                        theme::accent(1.)
                    } else {
                        k.color.map_or(theme::white(theme::ARROW_ALPHA), |c| theme::hex(c.0, 1.))
                    };
                    arrow(scene, &path, color, window);
                    if let Some(label) = k.label.as_deref().filter(|l| !l.is_empty()) {
                        arrow_label(scene, path.label, label, window, cx);
                    }
                }
            }
            Kind::Frame(_) => {}
        }
    }
    painted.decode.extend(media.take_waiting());
}

/// A frame's ground: a whisper of fill and edge.
fn frame(scene: &Scene<'_>, look: &Look<'_>, e: &Element, window: &mut Window) {
    let Kind::Frame(k) = &e.kind else { return };
    let b = scene.bounds(&geometry::element_rect(e));
    let fill = match k.fill {
        Fill::Default => theme::white(theme::FRAME_FILL),
        Fill::None => theme::white(0.),
        Fill::Color(c) => theme::hex(c.0, 1.),
    };
    let edge = if look.drop_frame == Some(e.id) {
        theme::accent(0.6)
    } else {
        theme::white(theme::FRAME_EDGE)
    };
    window.paint_quad(
        PaintQuad::new(b)
            .corner_radii(px(scene.len(theme::FRAME_RADIUS)))
            .background(fill)
            .border_widths(px(1.))
            .border_color(edge),
    );
}

/// A clip: the strip frame under the pointer while it is skimmed, its
/// frames while it has a player, its picture at rest otherwise (footage's
/// poster frame, a YouTube video's thumbnail); then the line a skim draws
/// and the clip's badges (none on a clip that can't play).
#[allow(clippy::too_many_arguments)]
fn clip(
    look: &Look<'_>,
    media: &mut MediaCache,
    at: f64,
    id: Id,
    path: &Path,
    rest: &Source,
    range: Option<(f64, f64)>,
    b: Bounds<Pixels>,
    drawn: f64,
    painted: &mut Painted,
    window: &mut Window,
    cx: &mut App,
) {
    let skim = look.skim.filter(|(s, _)| *s == id).map(|(_, f)| f);
    let shown = skim
        .and_then(|f| media.skim(path, f, drawn))
        .or_else(|| media.frame(id, path, at))
        .or_else(|| media.still(id, rest, drawn));
    tile(b, shown.as_ref(), window);
    let failure = shown.is_none().then(|| media.failure(id)).flatten();
    if let Some(sentence) = &failure {
        missing(b, id, sentence, media.failure_symbol(id), look, painted, window, cx);
    }
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    painted.footage.push(Clip {
        id,
        path: path.to_path_buf(),
        area: f64::from(w) * f64::from(h),
        drawn,
        range,
        wide: w >= theme::BADGE_FROM,
    });
    if failure.is_some() || media.cannot_play(id) {
        return;
    }
    if let Some(f) = skim {
        skim_line(b, f, window);
    }
    let hovered = look.hover.is_some_and(|(h, _)| h == id);
    let heard = look.heard == Some(id) && media.is_audible(id);
    badges(b, look.playing.contains(&id), hovered, heard, media.has_sound(id), window);
}

/// A picture filling its tile, cut at its long side; a quiet well while it
/// loads, which hides what lies under it as the picture will.
fn tile(b: Bounds<Pixels>, picture: Option<&Shown>, window: &mut Window) {
    match picture {
        Some(shown) => {
            let into = cover(b, shown.aspect());
            window.with_content_mask(Some(mask(b)), |window| window.paint_texture(into, shown.texture.clone()));
        }
        None => {
            window.paint_quad(PaintQuad::new(b).background(theme::hex(theme::CANVAS, 1.)));
            window.paint_quad(PaintQuad::new(b).background(theme::white(0.04)));
        }
    }
}

/// How far a skim is across a clip: a thin line along its foot.
fn skim_line(b: Bounds<Pixels>, fraction: f64, window: &mut Window) {
    let h = px(theme::SKIM_LINE);
    let foot = Bounds::new(point(b.origin.x, b.origin.y + b.size.height - h), size(b.size.width, h));
    window.paint_quad(PaintQuad::new(foot).background(theme::white(0.18)));
    let done = Bounds::new(foot.origin, size(foot.size.width * fraction.clamp(0., 1.) as f32, h));
    window.paint_quad(PaintQuad::new(done).background(theme::white(0.92)));
}

/// The symbol for what is wrong with a tile's file (screen points), drawn
/// in white at the words' strength over the tile's well; the least tile
/// that carries it.
const MISSING_GLYPH: f32 = 24.;
const MISSING_INK: u32 = 0x939393;
const MISSING_LEAST: f32 = 12.;
/// Locate… and Try Again: capsules 24 tall, their titles 10 in, 8 apart.
const FIX_HEIGHT: f32 = 24.;
const FIX_PAD: f32 = 10.;
const FIX_GAP: f32 = 8.;

/// A tile whose file couldn't be shown. A narrow tile shows the symbol for
/// what is wrong in its middle; a wider one the symbol over the sentence
/// that says it, and Locate… and Try Again under that, as much of them as
/// its height holds (the symbol goes first, then the buttons).
#[allow(clippy::too_many_arguments)]
fn missing(
    b: Bounds<Pixels>,
    id: Id,
    sentence: &str,
    symbol: Option<&str>,
    look: &Look<'_>,
    painted: &mut Painted,
    window: &mut Window,
    cx: &mut App,
) {
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let symbol = symbol.unwrap_or("exclamationmark.triangle");
    if w < theme::BADGE_FROM {
        let side = w.min(h);
        if side >= MISSING_LEAST {
            missing_glyph(symbol, (side * 0.4).clamp(8., MISSING_GLYPH), b.center(), window);
        }
        return;
    }
    let pad = 12.;
    let font = theme::CAPTION_SIZE;
    let line = px(font * theme::TEXT_LEADING);
    let wrap = px(w - 2. * pad);
    let quiet = theme::white(0.54);
    let text: SharedString = sentence.to_string().into();
    let words = (!sentence.is_empty())
        .then(|| {
            let runs = [run(sentence.len(), quiet, FontWeight::NORMAL)];
            window.text_system().shape_text(text, px(font), &runs, Some(wrap), Some(3)).ok()
        })
        .flatten();
    let words_h = words.as_ref().map_or(0., |s| f32::from(s.size(line).height));
    let titles: Vec<(Fix, ShapedLine)> = Fix::ALL
        .iter()
        .map(|fix| {
            let title: SharedString = fix.title().into();
            let runs = [run(title.len(), theme::white(0.92), FontWeight::MEDIUM)];
            (*fix, window.text_system().shape_line(title, px(font), &runs))
        })
        .collect();
    let row = titles.iter().map(|(_, t)| f32::from(t.width) + 2. * FIX_PAD).sum::<f32>()
        + FIX_GAP * (titles.len() - 1) as f32;
    let tall = |glyph: bool, fixes: bool| {
        (if glyph { MISSING_GLYPH + 8. } else { 0. }) + words_h + if fixes { 10. + FIX_HEIGHT } else { 0. }
    };
    let room = h - 2. * pad;
    let mut fixes = row <= w - 2. * pad;
    let glyph = tall(true, fixes) <= room;
    if tall(glyph, fixes) > room {
        fixes = false;
    }
    let mut y = b.origin.y + px((h - tall(glyph, fixes)) / 2.);
    if glyph {
        missing_glyph(symbol, MISSING_GLYPH, point(b.center().x, y + px(MISSING_GLYPH / 2.)), window);
        y += px(MISSING_GLYPH + 8.);
    }
    if let Some(words) = words {
        let at = point(b.origin.x + px(pad), y);
        let along = Some(Bounds::new(at, size(wrap, line)));
        window.with_content_mask(Some(mask(b)), |window| {
            let _ = words.paint(at, line, TextAlign::Center, along, window, cx);
        });
        y += px(words_h);
    }
    if !fixes {
        return;
    }
    y += px(10.);
    let mut x = b.center().x - px(row / 2.);
    for (fix, title) in titles {
        let wide = f32::from(title.width) + 2. * FIX_PAD;
        let at = Bounds::new(point(x, y), size(px(wide), px(FIX_HEIGHT)));
        let lit = look.fix_hover == Some((id, fix));
        let fill = theme::white(if lit { 0.22 } else { 0.14 });
        window.paint_quad(PaintQuad::new(at).corner_radii(px(FIX_HEIGHT / 2.)).background(fill));
        let origin = point(at.origin.x + px(FIX_PAD), at.origin.y + (at.size.height - line) / 2.);
        let _ = title.paint(origin, line, TextAlign::Left, None, window, cx);
        painted.fixes.push((id, fix, at));
        x += px(wide + FIX_GAP);
    }
}

/// The symbol `name`, `points` tall, centred on `c`, in [`MISSING_INK`];
/// drawn from the nearest larger of [`SYMBOL_SIZES`] so a zoom draws each
/// once.
fn missing_glyph(name: &str, points: f32, c: Point<Pixels>, window: &mut Window) {
    let scale = window.scale_factor();
    let drawn = SYMBOL_SIZES.iter().copied().find(|s| *s >= points).unwrap_or(SYMBOL_SIZES[SYMBOL_SIZES.len() - 1]);
    let Some(image) = pm_shell::symbol::rasterize(name, drawn, pm_shell::symbol::Weight::Regular, MISSING_INK, scale)
    else {
        return;
    };
    let s = image.size(0);
    let k = points / drawn;
    let (w, h) = (s.width.0 as f32 / scale * k, s.height.0 as f32 / scale * k);
    let at = Bounds::new(point(c.x - px(w / 2.), c.y - px(h / 2.)), size(px(w), px(h)));
    let _ = window.paint_image(at, at, Corners::default(), 0., image, 0, false);
}

/// Why a picture couldn't be made, in a calm sentence across its tile (on
/// tiles wide enough to read it).
fn trouble(b: Bounds<Pixels>, sentence: &str, window: &mut Window, cx: &mut App) {
    let w = f32::from(b.size.width);
    if w < theme::BADGE_FROM || sentence.is_empty() {
        return;
    }
    let font_size = theme::CAPTION_SIZE;
    let line = px(font_size * theme::TEXT_LEADING);
    let pad = 12.;
    let wrap = px(w - 2. * pad);
    let color = theme::white(0.54);
    let text: SharedString = sentence.to_string().into();
    let Ok(shaped) = window.text_system().shape_text(
        text,
        px(font_size),
        &[run(sentence.len(), color, FontWeight::NORMAL)],
        Some(wrap),
        Some(3),
    ) else {
        return;
    };
    let height = shaped.size(line).height;
    let origin = point(b.origin.x + px(pad), b.center().y - height / 2.);
    let along = Some(Bounds::new(origin, size(wrap, line)));
    window.with_content_mask(Some(mask(b)), |window| {
        let _ = shaped.paint(origin, line, TextAlign::Center, along, window, cx);
    });
}

/// A YouTube video on its way: its thumbnail (once read) under its title,
/// how far the download has come, or why it failed.
fn youtube_status(b: Bounds<Pixels>, k: &pm_storyboard::Youtube, fetch: Option<&Fetch>, window: &mut Window, cx: &mut App) {
    let title = youtube_title(k);
    let failed = fetch.and_then(Fetch::failure);
    let status = match (failed, fetch, k.download) {
        (Some(_), _, _) => None,
        (None, Some(fetch), _) => Some(fetch.label()),
        (None, None, pm_storyboard::Download::Failed) => Some("Couldn’t download · Double-click to try again".to_string()),
        (None, None, _) => Some("Waiting to download".to_string()),
    };
    match failed {
        Some(sentence) => {
            window.paint_quad(PaintQuad::new(b).background(hsla(0., 0., 0., 0.45)));
            trouble(b, &format!("{sentence} Double-click to try again."), window, cx);
            caption(b, title, None, window, cx);
        }
        None => caption(b, title, status.as_deref(), window, cx),
    }
    if let Some(fraction) = fetch.and_then(Fetch::fraction) {
        let h = px(theme::SKIM_LINE);
        let foot = Bounds::new(point(b.origin.x, b.origin.y + b.size.height - h), size(b.size.width, h));
        window.paint_quad(PaintQuad::new(foot).background(theme::white(0.18)));
        let done = Bounds::new(foot.origin, size(foot.size.width * fraction.clamp(0., 1.) as f32, h));
        window.paint_quad(PaintQuad::new(done).background(theme::accent(1.)));
    }
}

/// A YouTube video's name on its tile: its title once read, never the
/// link (Copy puts the link on the pasteboard).
fn youtube_title(k: &pm_storyboard::Youtube) -> &str {
    k.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("YouTube video")
}

/// The bounds a picture of `aspect` takes to cover `b`, centred.
pub fn cover(b: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let (iw, ih) = if w / h.max(0.001) > aspect { (w, w / aspect.max(0.001)) } else { (h * aspect, h) };
    Bounds::new(
        point(b.origin.x + px((w - iw) / 2.), b.origin.y + px((h - ih) / 2.)),
        size(px(iw), px(ih)),
    )
}

/// The bounds a picture of `aspect` takes inside `b`, whole and centred.
pub fn contain(b: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let (iw, ih) = if w / h.max(0.001) > aspect { (h * aspect, h) } else { (w, w / aspect.max(0.001)) };
    Bounds::new(
        point(b.origin.x + px((w - iw) / 2.), b.origin.y + px((h - ih) / 2.)),
        size(px(iw), px(ih)),
    )
}

pub fn mask(b: Bounds<Pixels>) -> ContentMask<Pixels> {
    ContentMask {
        bounds: b,
        shape: b,
        ..Default::default()
    }
}

/// A clip too narrow for its badges carries one smaller mark in their
/// corner, when it has room for it (screen points).
const COMPACT_BADGE: f32 = 18.;
const COMPACT_INSET: f32 = 5.;

/// Where a narrow clip's one mark stands in its tile `b`, top right, if
/// the tile has room for it.
pub fn compact_badge(b: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let (d, inset) = (COMPACT_BADGE, COMPACT_INSET);
    (w.min(h) >= d + 2. * inset)
        .then(|| Bounds::new(point(b.origin.x + px(w - inset - d), b.origin.y + px(inset)), size(px(d), px(d))))
}

/// Where a clip's badges stand in its tile `b`: play (or pause) in the
/// top-right corner, and the speaker to its left.
pub fn badge_bounds(b: Bounds<Pixels>) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let d = theme::BADGE;
    let inset = theme::BADGE_INSET;
    let play = Bounds::new(
        point(b.origin.x + b.size.width - px(inset + d), b.origin.y + px(inset)),
        size(px(d), px(d)),
    );
    let sound = Bounds::new(point(play.origin.x - px(d + theme::BADGE_GAP), play.origin.y), play.size);
    (play, sound)
}

/// A clip's round marks: play (or pause) and, for a clip with sound, the
/// speaker that lets it be heard. A playing clip shows them only under the
/// pointer; the clip that is heard always shows its speaker. A clip too
/// narrow for them shows one smaller mark, and only when asked: play or
/// pause under the pointer, the speaker while it is heard.
fn badges(b: Bounds<Pixels>, playing: bool, hovered: bool, heard: bool, sound: bool, window: &mut Window) {
    if f32::from(b.size.width) < theme::BADGE_FROM {
        let Some(mark) = compact_badge(b) else { return };
        if hovered {
            disc(mark, window);
            play_glyph(mark, playing, window);
        } else if playing && heard && sound {
            disc(mark, window);
            speaker_glyph(mark, true, window);
        }
        return;
    }
    let (play, speaker) = badge_bounds(b);
    if sound && playing && (hovered || heard) {
        disc(speaker, window);
        speaker_glyph(speaker, heard, window);
    }
    if playing && !hovered {
        return;
    }
    disc(play, window);
    play_glyph(play, playing, window);
}

/// Play's triangle, or pause's two bars while it plays, in the middle of
/// the disc `b`, drawn to its size.
fn play_glyph(b: Bounds<Pixels>, playing: bool, window: &mut Window) {
    let unit = f32::from(b.size.width) / theme::BADGE;
    let c = b.center();
    let mut path = PathBuilder::fill();
    if playing {
        let (w, h, gap) = (2.5 * unit, 9. * unit, 3. * unit);
        for x in [-(gap / 2. + w), gap / 2.] {
            let o = point(c.x + px(x), c.y - px(h / 2.));
            path.move_to(o);
            path.line_to(point(o.x + px(w), o.y));
            path.line_to(point(o.x + px(w), o.y + px(h)));
            path.line_to(point(o.x, o.y + px(h)));
            path.close();
        }
    } else {
        let s = 9. * unit;
        path.move_to(point(c.x - px(s * 0.38), c.y - px(s / 2.)));
        path.line_to(point(c.x + px(s * 0.62), c.y));
        path.line_to(point(c.x - px(s * 0.38), c.y + px(s / 2.)));
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, theme::white(0.95));
    }
}

/// The speaker, sounding while the clip is heard and crossed out while it
/// isn't, in the middle of the disc `b`, drawn to its size.
fn speaker_glyph(b: Bounds<Pixels>, heard: bool, window: &mut Window) {
    let name = if heard { "speaker.wave.2.fill" } else { "speaker.slash.fill" };
    let glyph = 11. * f32::from(b.size.width) / theme::BADGE;
    let scale = window.scale_factor();
    if let Some(image) = pm_shell::symbol::rasterize(name, glyph, pm_shell::symbol::Weight::Semibold, 0xffffff, scale) {
        let s = image.size(0);
        let (w, h) = (s.width.0 as f32 / scale, s.height.0 as f32 / scale);
        let at = Bounds::new(point(b.center().x - px(w / 2.), b.center().y - px(h / 2.)), size(px(w), px(h)));
        let _ = window.paint_image(at, at, Corners::default(), 0., image, 0, false);
    }
}

/// A badge's round ground.
fn disc(b: Bounds<Pixels>, window: &mut Window) {
    window.paint_quad(PaintQuad::new(b).corner_radii(b.size.width / 2.).background(hsla(0., 0., 0., 0.45)));
}

/// A title across the foot of a tile (a YouTube video's), with what is
/// happening to it at its end.
fn caption(b: Bounds<Pixels>, title: &str, status: Option<&str>, window: &mut Window, cx: &mut App) {
    if f32::from(b.size.width) < 160. || title.is_empty() {
        return;
    }
    let size_ = theme::CAPTION_SIZE;
    let line = size_ * 1.3;
    let pad = 10.;
    let band = Bounds::new(
        point(b.origin.x, b.origin.y + b.size.height - px(line + 2. * pad)),
        size(b.size.width, px(line + 2. * pad)),
    );
    window.paint_quad(PaintQuad::new(band).background(hsla(0., 0., 0., 0.55)));
    let mut room = Bounds::new(
        point(band.origin.x + px(pad), band.origin.y + px(pad)),
        size(band.size.width - px(2. * pad), px(line)),
    );
    if let Some(status) = status.filter(|s| !s.is_empty()) {
        let text: SharedString = status.to_string().into();
        let color = theme::white(0.54);
        let shaped = window
            .text_system()
            .shape_line(text.clone(), px(size_), &[run(text.len(), color, FontWeight::NORMAL)]);
        let w = shaped.width.min(room.size.width * 0.6);
        let at = Bounds::new(point(room.origin.x + room.size.width - w, room.origin.y), size(w, px(line)));
        single_line(status, at, size_, FontWeight::NORMAL, color, window, cx);
        room.size.width = (room.size.width - w - px(12.)).max(px(0.));
    }
    single_line(title, room, size_, FontWeight::MEDIUM, theme::white(0.92), window, cx);
}

/// Where a file card shows its picture: above its name, inside its padding.
fn picture_well(scene: &Scene<'_>, b: Bounds<Pixels>) -> Bounds<Pixels> {
    let pad = px(scene.len(theme::CARD_PAD));
    let bottom = b.origin.y + b.size.height * 0.62 - pad / 2.;
    Bounds::new(
        point(b.origin.x + pad, b.origin.y + pad),
        size((b.size.width - pad * 2.).max(px(0.)), (bottom - b.origin.y - pad).max(px(0.))),
    )
}

/// The sizes symbols are drawn at (points), so a zoom draws each once and
/// scales it between them.
const SYMBOL_SIZES: [f32; 10] = [8., 12., 16., 24., 32., 48., 64., 96., 128., 192.];

/// A card for something shown by its name: a file, with Quick Look's
/// picture of it (or its icon), or a page with no picture yet.
#[allow(clippy::too_many_arguments)]
fn card(
    scene: &Scene<'_>,
    b: Bounds<Pixels>,
    symbol: &str,
    name: &str,
    kind: &str,
    picture: Option<&Shown>,
    window: &mut Window,
    cx: &mut App,
) {
    let r = px(scene.len(theme::CARD_RADIUS));
    window.paint_quad(
        PaintQuad::new(b)
            .corner_radii(r)
            .background(theme::white(0.05))
            .border_widths(px(1.))
            .border_color(theme::white(0.06)),
    );
    let zoom = scene.zoom() as f32;
    match picture {
        Some(shown) => {
            let well = picture_well(scene, b);
            let fit = if shown.icon {
                let side = f32::from(well.size.width).min(f32::from(well.size.height)) * 0.8;
                let side = side.min(96. * zoom);
                Bounds::new(point(well.center().x - px(side / 2.), well.center().y - px(side / 2.)), size(px(side), px(side)))
            } else {
                contain(well, shown.aspect())
            };
            if f32::from(fit.size.width) >= 1. {
                window.paint_texture(fit, shown.texture.clone());
            }
        }
        None => {
            let glyph = 40. * zoom;
            if glyph >= 6. {
                let scale = window.scale_factor();
                let drawn = SYMBOL_SIZES.iter().copied().find(|s| *s >= glyph).unwrap_or(SYMBOL_SIZES[SYMBOL_SIZES.len() - 1]);
                if let Some(image) = pm_shell::symbol::rasterize(symbol, drawn, pm_shell::symbol::Weight::Regular, 0xffffff, scale) {
                    let s = image.size(0);
                    let k = glyph / drawn;
                    let (w, h) = (s.width.0 as f32 / scale * k, s.height.0 as f32 / scale * k);
                    let c = point(b.center().x, b.origin.y + b.size.height * 0.38);
                    let at = Bounds::new(point(c.x - px(w / 2.), c.y - px(h / 2.)), size(px(w), px(h)));
                    let _ = window.paint_image(at, at, Corners::default(), 0., image, 0, false);
                }
            }
        }
    }
    let name_size = 14. * zoom;
    if name_size >= theme::GREEK_BELOW {
        let pad = px(16. * zoom);
        let line = name_size * 1.3;
        let top = b.origin.y + b.size.height * 0.62;
        let room = Bounds::new(point(b.origin.x + pad, top), size(b.size.width - pad * 2., px(line)));
        single_line(name, room, name_size, FontWeight::MEDIUM, theme::white(0.9), window, cx);
        let kind_size = 12. * zoom;
        let room = Bounds::new(point(room.origin.x, top + px(line + 2. * zoom)), size(room.size.width, px(kind_size * 1.3)));
        single_line(kind, room, kind_size, FontWeight::NORMAL, theme::white(0.54), window, cx);
    }
}

pub fn run(len: usize, color: Hsla, weight: FontWeight) -> TextRun {
    TextRun {
        len,
        font: Font {
            weight,
            ..font(pm_design::TEXT_FONT)
        },
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    }
}

pub fn weight(w: Weight) -> FontWeight {
    match w {
        Weight::Regular => FontWeight::NORMAL,
        Weight::Medium => FontWeight::MEDIUM,
        Weight::Semibold => FontWeight::SEMIBOLD,
        Weight::Bold => FontWeight::BOLD,
    }
}

fn align(a: pm_storyboard::Align) -> TextAlign {
    match a {
        pm_storyboard::Align::Left => TextAlign::Left,
        pm_storyboard::Align::Center => TextAlign::Center,
        pm_storyboard::Align::Right => TextAlign::Right,
    }
}

/// The host time a paint made now reaches the screen, a refresh from now:
/// the time clips show their frames for.
pub fn on_screen() -> f64 {
    pm_storyboard_media::host_time() + 1. / 120.
}

/// One line in `room`, its end fading out when it is longer than the room.
pub fn single_line(
    text: &str,
    room: Bounds<Pixels>,
    font_size: f32,
    weight: FontWeight,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    if text.is_empty() || font_size < 1. {
        return;
    }
    let text: SharedString = text.lines().next().unwrap_or_default().to_string().into();
    let line = window
        .text_system()
        .shape_line(text.clone(), px(font_size), &[run(text.len(), color, weight)]);
    fading_line(&line, room, window, cx);
}

/// A shaped line in `room`, its end fading out when it is longer than the
/// room.
fn fading_line(line: &ShapedLine, room: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let over = line.width > room.size.width;
    let clip = ContentMask {
        bounds: room,
        shape: room,
        fade_out: Edges {
            right: if over { px(20f32.min(f32::from(room.size.width) / 3.)) } else { px(0.) },
            ..Default::default()
        },
        ..Default::default()
    };
    window.with_content_mask(Some(clip), |window| {
        let _ = line.paint(room.origin, room.size.height, TextAlign::Left, None, window, cx);
    });
}

/// An element's words laid out where they are drawn.
pub struct Laid {
    pub shaped: Option<ShapedText>,
    pub origin: Point<Pixels>,
    pub line_height: Pixels,
    /// The element's box on screen: where its words may be pressed.
    pub clip: Bounds<Pixels>,
    pub width: Pixels,
    pub align: TextAlign,
    pub font_size: f32,
    pub color: Hsla,
}

fn inset(b: Bounds<Pixels>, by: Pixels) -> Bounds<Pixels> {
    Bounds::new(
        point(b.origin.x + by, b.origin.y + by),
        size((b.size.width - by * 2.).max(px(1.)), (b.size.height - by * 2.).max(px(0.))),
    )
}

/// The words of a note (inside its inset), a text (in its box, at its exact
/// size on screen) or a shape (centred), laid out for painting and editing.
/// No glyphs are shaped below the size text is legible at.
pub fn layout_text(scene: &Scene<'_>, e: &Element, body: &str, window: &mut Window) -> Option<Laid> {
    let b = scene.bounds(&geometry::element_rect(e));
    let ui = theme::ui();
    let (inner, font_size, w, alignment, color, centred, leading) = match &e.kind {
        Kind::Note(k) => (
            inset(b, px(scene.len(theme::NOTE_PAD))),
            scene.len(theme::NOTE_TEXT),
            ui.regular,
            TextAlign::Left,
            gpui::rgb_to_hsla(theme::note_colors(k.color).ink),
            false,
            ui.reading_leading,
        ),
        Kind::Text(k) => (b, scene.len(k.size), weight(k.weight), align(k.align), theme::hex(k.color.0, 1.), false, theme::text_leading(k.size)),
        Kind::Shape(_) => (
            inset(b, px(scene.len(12.))),
            scene.len(theme::SHAPE_TEXT),
            ui.medium,
            TextAlign::Center,
            theme::white(0.92),
            true,
            ui.dense_leading,
        ),
        _ => return None,
    };
    if font_size < 1. {
        return None;
    }
    let wrap = (!matches!(&e.kind, Kind::Text(k) if k.hug)).then_some(inner.size.width);
    let line_height = px(font_size * leading);
    let shaped = if body.is_empty() || font_size < theme::GREEK_BELOW {
        None
    } else {
        window.text_system().shape_text(body.to_string(), px(font_size), &[run(body.len(), color, w)], wrap, None).ok()
    };
    let height = shaped.as_ref().map_or(line_height, |s| s.size(line_height).height.max(line_height));
    let origin = if centred { point(inner.origin.x, inner.center().y - height / 2.) } else { inner.origin };
    Some(Laid { shaped, origin, line_height, clip: b, width: inner.size.width, align: alignment, font_size, color })
}

/// Paints an element's words; grey bars when they are too small to read.
fn words(scene: &Scene<'_>, e: &Element, body: &str, window: &mut Window, cx: &mut App) {
    if body.is_empty() {
        return;
    }
    let Some(laid) = layout_text(scene, e, body, window) else { return };
    if laid.font_size < theme::GREEK_BELOW {
        let bottom = laid.clip.origin.y + laid.clip.size.height;
        let room = Bounds::new(laid.origin, size(laid.width, (bottom - laid.origin.y).max(laid.line_height)));
        greek(room, body, laid.font_size, laid.line_height, laid.color, window);
        return;
    }
    let Some(shaped) = &laid.shaped else { return };
    let along = Some(Bounds::new(laid.origin, size(laid.width, laid.line_height)));
    let clip = match e.kind {
        Kind::Text(_) => None,
        _ => Some(mask(laid.clip)),
    };
    window.with_content_mask(clip, |window| {
        let _ = shaped.paint(laid.origin, laid.line_height, laid.align, along, window, cx);
    });
}

/// Text too small to read, as a bar per line.
fn greek(b: Bounds<Pixels>, body: &str, font_size: f32, line_height: Pixels, color: Hsla, window: &mut Window) {
    let per_char = font_size * 0.5;
    let room = f32::from(b.size.width);
    let mut y = b.origin.y;
    let bottom = b.origin.y + b.size.height;
    for line in body.lines() {
        let mut left = line.chars().count() as f32 * per_char;
        loop {
            if y + line_height > bottom {
                return;
            }
            let w = left.min(room);
            if w > 0.5 {
                window.paint_quad(
                    PaintQuad::new(Bounds::new(
                        point(b.origin.x, y + line_height * 0.3),
                        size(px(w), line_height * 0.4),
                    ))
                    .background({
                        let mut c = color;
                        c.alpha *= 0.35;
                        c
                    }),
                );
            }
            y += line_height;
            left -= room;
            if left <= 0. {
                break;
            }
        }
    }
}

/// A sticky note: its paper with a hairline edge, in the card's corner
/// ([`theme::note_radius`]), and its words inset.
fn note(scene: &Scene<'_>, e: &Element, b: Bounds<Pixels>, body: &str, color: NoteColor, window: &mut Window, cx: &mut App) {
    let paper = theme::note_colors(color);
    window.paint_quad(
        PaintQuad::new(b)
            .corner_radii(px(scene.len(theme::note_radius(e.w, e.h))))
            .background(theme::hex(paper.paper, 1.))
            .border_widths(px(1.))
            .border_color(theme::white(theme::NOTE_EDGE)),
    );
    words(scene, e, body, window, cx);
}

/// A rectangle, ellipse or diamond, filled and edged, with its text centred.
fn shape(scene: &Scene<'_>, e: &Element, b: Bounds<Pixels>, k: &pm_storyboard::Shape, window: &mut Window, cx: &mut App) {
    let fill = match k.fill {
        Fill::Default => Some(theme::white(theme::SHAPE_FILL)),
        Fill::None => None,
        Fill::Color(c) => Some(theme::hex(c.0, 1.)),
    };
    let stroke = k.stroke.map_or(theme::white(theme::SHAPE_EDGE), |c| theme::hex(c.0, 1.));
    let width = scene.len(k.stroke_width.unwrap_or(theme::SHAPE_STROKE)).max(1.);
    outline_shape(k.shape, b, fill, Some((stroke, width)), window);
    if let Some(body) = k.text.as_deref() {
        words(scene, e, body, window, cx);
    }
}

/// A shape's outline in `b`, filled and stroked.
pub fn outline_shape(
    kind: ShapeKind,
    b: Bounds<Pixels>,
    fill: Option<Hsla>,
    stroke: Option<(Hsla, f32)>,
    window: &mut Window,
) {
    if kind == ShapeKind::Rectangle {
        let mut q = PaintQuad::new(b).corner_radii(px(rectangle_radius(b)));
        if let Some(fill) = fill {
            q = q.background(fill);
        }
        if let Some((color, width)) = stroke {
            q = q.border_widths(px(width)).border_color(color);
        }
        window.paint_quad(q);
        return;
    }
    let build = |builder: &mut PathBuilder| match kind {
        ShapeKind::Ellipse => ellipse(builder, b),
        _ => {
            let c = b.center();
            builder.move_to(point(c.x, b.origin.y));
            builder.line_to(point(b.origin.x + b.size.width, c.y));
            builder.line_to(point(c.x, b.origin.y + b.size.height));
            builder.line_to(point(b.origin.x, c.y));
            builder.close();
        }
    };
    if let Some(fill) = fill {
        let mut p = PathBuilder::fill();
        build(&mut p);
        if let Ok(p) = p.build() {
            window.paint_path(p, fill);
        }
    }
    if let Some((color, width)) = stroke {
        let mut p = PathBuilder::stroke(px(width));
        build(&mut p);
        if let Ok(p) = p.build() {
            window.paint_path(p, color);
        }
    }
}

/// A rectangle shape's corner on screen: 6 % of its short side, 12 at most.
fn rectangle_radius(b: Bounds<Pixels>) -> f32 {
    (f32::from(b.size.width).min(f32::from(b.size.height)) * 0.06).min(12.)
}

fn ellipse(b: &mut PathBuilder, r: Bounds<Pixels>) {
    let k = 0.552_284_8_f32;
    let c = r.center();
    let (rx, ry) = (r.size.width / 2., r.size.height / 2.);
    b.move_to(point(c.x + rx, c.y));
    b.cubic_bezier_to(point(c.x, c.y + ry), point(c.x + rx, c.y + ry * k), point(c.x + rx * k, c.y + ry));
    b.cubic_bezier_to(point(c.x - rx, c.y), point(c.x - rx * k, c.y + ry), point(c.x - rx, c.y + ry * k));
    b.cubic_bezier_to(point(c.x, c.y - ry), point(c.x - rx, c.y - ry * k), point(c.x - rx * k, c.y - ry));
    b.cubic_bezier_to(point(c.x + rx, c.y), point(c.x + rx * k, c.y - ry), point(c.x + rx, c.y - ry * k));
    b.close();
}

/// A filled outline (a sketch stroke's) at `offset` canvas units.
fn polygon(scene: &Scene<'_>, outline: &[kurbo::Point], offset: (f64, f64), color: Hsla, window: &mut Window) {
    let [first, rest @ ..] = outline else { return };
    let mut p = PathBuilder::fill();
    p.move_to(scene.point(first.x + offset.0, first.y + offset.1));
    for q in rest {
        p.line_to(scene.point(q.x + offset.0, q.y + offset.1));
    }
    p.close();
    if let Ok(p) = p.build() {
        window.paint_path(p, color);
    }
}

fn segment(builder: &mut PathBuilder, scene: &Scene<'_>, seg: &PathSeg) {
    match seg {
        PathSeg::Line(l) => {
            builder.move_to(scene.kpoint(l.p0));
            builder.line_to(scene.kpoint(l.p1));
        }
        PathSeg::Quad(q) => {
            builder.move_to(scene.kpoint(q.p0));
            builder.curve_to(scene.kpoint(q.p2), scene.kpoint(q.p1));
        }
        PathSeg::Cubic(c) => {
            builder.move_to(scene.kpoint(c.p0));
            builder.cubic_bezier_to(scene.kpoint(c.p3), scene.kpoint(c.p1), scene.kpoint(c.p2));
        }
    }
}

/// The shortest an arrowhead is drawn, in screen points: zoomed out, the
/// model's head would shrink to a speck and the arrow lose its direction.
const ARROW_HEAD_MIN: f64 = 7.;

/// An arrowhead's length in canvas units at `zoom` on an arrow `length`
/// long: the model's, or long enough to read on screen when zoomed out,
/// though never more than half the arrow.
fn head_on_screen(zoom: f64, length: f64) -> f64 {
    let own = model::head_length(model::ARROW_WIDTH);
    own.max((ARROW_HEAD_MIN / zoom.max(1e-6)).min(length / 2.))
}

/// An arrow: its shaft and its filled head, never shorter on screen than
/// [`ARROW_HEAD_MIN`], both over a dark stroke a screen point outside
/// them so the cut's direction holds over pale footage.
pub fn arrow(scene: &Scene<'_>, path: &ArrowPath, color: Hsla, window: &mut Window) {
    let width = scene.len(model::ARROW_WIDTH).max(1.);
    let zoom = scene.zoom();
    let legible = (zoom * model::head_length(model::ARROW_WIDTH) < ARROW_HEAD_MIN)
        .then(|| model::shaft_and_head(&path.curve, head_on_screen(zoom, path.curve.arclen(1e-3))));
    let (shaft_seg, tip) = legible.as_ref().map_or((&path.shaft, &path.head), |(s, h)| (s, h));
    let under = hsla(0., 0., 0., theme::HALO_ALPHA);
    let head = |builder: &mut PathBuilder| {
        builder.move_to(scene.kpoint(tip[0]));
        builder.line_to(scene.kpoint(tip[1]));
        builder.line_to(scene.kpoint(tip[2]));
        builder.close();
    };
    let shaft = |w: f32| {
        let mut b = PathBuilder::stroke(px(w));
        segment(&mut b, scene, shaft_seg);
        b.build().ok()
    };
    let mut rim = PathBuilder::stroke(px(2. * theme::HALO_WIDTH));
    head(&mut rim);
    let mut fill = PathBuilder::fill();
    head(&mut fill);
    let layers = [
        (shaft(width + 2. * theme::HALO_WIDTH), under),
        (rim.build().ok(), under),
        (shaft(width), color),
        (fill.build().ok(), color),
    ];
    for (path, paint) in layers {
        if let Some(p) = path {
            window.paint_path(p, paint);
        }
    }
}

/// An arrow's label on a canvas-coloured patch.
fn arrow_label(scene: &Scene<'_>, at: kurbo::Point, label: &str, window: &mut Window, cx: &mut App) {
    let font_size = scene.len(12.);
    if font_size < theme::GREEK_BELOW {
        return;
    }
    let text: SharedString = label.lines().next().unwrap_or_default().to_string().into();
    let line = window
        .text_system()
        .shape_line(text.clone(), px(font_size), &[run(text.len(), theme::white(0.8), FontWeight::MEDIUM)]);
    let pad = px(scene.len(4.));
    let h = px(font_size * 1.3);
    let c = scene.kpoint(at);
    let patch = Bounds::new(
        point(c.x - line.width / 2. - pad, c.y - h / 2.),
        size(line.width + pad * 2., h),
    );
    window.paint_quad(
        PaintQuad::new(patch)
            .corner_radii(px(scene.len(4.)))
            .background(theme::hex(theme::CANVAS, 1.)),
    );
    let _ = line.paint(point(patch.origin.x + pad, patch.origin.y), h, TextAlign::Left, None, window, cx);
}

/// How far outside an element its outline stands: text, notes and shapes
/// get room; pictures, frames and embeds are outlined flush.
fn pad(e: &Element) -> f32 {
    match e.kind {
        Kind::Text(_) | Kind::Note(_) | Kind::Shape(_) | Kind::Sketch(_) => theme::SELECTION_PAD,
        _ => 0.,
    }
}

fn padded(b: Bounds<Pixels>, by: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(b.origin.x - px(by), b.origin.y - px(by)),
        size(b.size.width + px(2. * by), b.size.height + px(2. * by)),
    )
}

/// An outline on screen: the box it stands on and its corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub bounds: Bounds<Pixels>,
    pub radii: Corners<Pixels>,
}

impl Outline {
    fn new(bounds: Bounds<Pixels>, radius: f32) -> Outline {
        Outline { bounds, radii: Corners::all(px(radius)) }
    }

    /// The same outline `by` further out, every corner concentric with
    /// its own (`Radii::around`).
    pub fn around(self, by: f32) -> Outline {
        let radius = theme::ui().radius;
        let r = |c: Pixels| px(radius.around(f32::from(c), by));
        let c = self.radii;
        Outline {
            bounds: padded(self.bounds, by),
            radii: Corners {
                top_left: r(c.top_left),
                top_right: r(c.top_right),
                bottom_right: r(c.bottom_right),
                bottom_left: r(c.bottom_left),
            },
        }
    }

    fn corner(&self, corner: model::Corner) -> Pixels {
        match corner {
            model::Corner::TopLeft => self.radii.top_left,
            model::Corner::TopRight => self.radii.top_right,
            model::Corner::BottomRight => self.radii.bottom_right,
            model::Corner::BottomLeft => self.radii.bottom_left,
        }
    }

    /// Where a corner's handle stands: on the outline's arc, halfway round
    /// it, so a rounded outline's handles sit on it and a square one's on
    /// its corners.
    pub fn handle(&self, corner: model::Corner) -> Point<Pixels> {
        let short = f32::from(self.bounds.size.width).min(f32::from(self.bounds.size.height));
        let r = f32::from(self.corner(corner)).min(short / 2.).max(0.);
        let d = px(r * (1. - std::f32::consts::FRAC_1_SQRT_2));
        let c = corner_point(self.bounds, corner);
        match corner {
            model::Corner::TopLeft => point(c.x + d, c.y + d),
            model::Corner::TopRight => point(c.x - d, c.y + d),
            model::Corner::BottomRight => point(c.x - d, c.y - d),
            model::Corner::BottomLeft => point(c.x + d, c.y - d),
        }
    }
}

fn ring(o: Outline, color: Hsla, width: f32, window: &mut Window) {
    window.paint_quad(PaintQuad::new(o.bounds).corner_radii(o.radii).border_widths(px(width)).border_color(color));
}

/// An outline over a dark stroke just outside it, so it holds over pale
/// pictures as well as the dark stage.
fn haloed(o: Outline, color: Hsla, window: &mut Window) {
    ring(o.around(theme::HALO_WIDTH), hsla(0., 0., 0., theme::HALO_ALPHA * color.alpha), theme::HALO_WIDTH, window);
    ring(o, color, theme::SELECTION_WIDTH, window);
}

/// The corner an element's own surface is drawn with, on screen: a
/// frame's, a card's or a note's (scene radii, so they zoom), a rectangle
/// shape's, an ellipse's round end; square for pictures, clips, text and
/// sketches. `cards` are the HTML pages drawn as cards this frame.
pub fn surface_radius(scene: &Scene<'_>, e: &Element, cards: &[Id]) -> f32 {
    match &e.kind {
        Kind::Frame(_) => scene.len(theme::FRAME_RADIUS),
        Kind::File(_) => scene.len(theme::CARD_RADIUS),
        Kind::Html(_) if cards.contains(&e.id) => scene.len(theme::CARD_RADIUS),
        Kind::Note(_) => scene.len(theme::note_radius(e.w, e.h)),
        Kind::Shape(k) => {
            let b = scene.bounds(&geometry::element_rect(e));
            match k.shape {
                ShapeKind::Rectangle => rectangle_radius(b),
                ShapeKind::Ellipse => f32::from(b.size.width).min(f32::from(b.size.height)) / 2.,
                _ => 0.,
            }
        }
        _ => 0.,
    }
}

/// An element's outline in the window: [`pad`] outside its surface, its
/// corners concentric with the surface's.
pub fn outline(scene: &Scene<'_>, e: &Element, cards: &[Id]) -> Outline {
    Outline::new(scene.bounds(&geometry::bounds(e)), surface_radius(scene, e, cards)).around(pad(e))
}

/// The box an element's outline and handles stand on, in the window.
pub fn outline_bounds(scene: &Scene<'_>, e: &Element) -> Bounds<Pixels> {
    padded(scene.bounds(&geometry::bounds(e)), pad(e))
}

/// Paints what the tools draw over the board.
pub fn overlay(scene: &Scene<'_>, look: &Look<'_>, titles: &mut Titles, painted: &mut Painted, window: &mut Window, cx: &mut App) {
    let doc = scene.doc;
    let view = scene.view(16.);
    frame_titles(scene, look, titles, painted, window, cx);
    if let Some((id, strength)) = look.hover
        && !look.selected.contains(&id)
        && let Some(e) = doc.element(id)
        && !e.is_arrow()
        && strength > 0.
    {
        ring(outline(scene, e, &painted.cards), theme::accent(theme::HOVER_ALPHA * strength), theme::SELECTION_WIDTH, window);
    }
    if let Some(id) = look.bind
        && let Some(e) = doc.element(id)
    {
        ring(outline(scene, e, &painted.cards), theme::accent(0.6), 1.5, window);
    }
    let selected: Vec<&Element> = look.selected.iter().filter_map(|id| doc.element(*id)).collect();
    let many = selected.len() > 1;
    for e in &selected {
        if !geometry::bounds(e).intersects(&view) {
            continue;
        }
        if let Kind::Arrow(_) = e.kind {
            if !many && let Some(path) = model::arrow_path(doc, e) {
                for end in [path.from.point, path.to.point] {
                    end_handle(scene.kpoint(end), window);
                }
            }
            continue;
        }
        let alpha = if many { theme::MEMBER_ALPHA } else { 1. };
        // A page in use covers its element: its outline stands outside it,
        // as a note's does, and it has no handles until it closes.
        let own = outline(scene, e, &painted.cards);
        let own = if look.live == Some(e.id) { own.around(theme::SELECTION_PAD) } else { own };
        haloed(own, theme::accent(alpha), window);
    }
    let boxed: Vec<&&Element> = selected.iter().filter(|e| !e.is_arrow()).collect();
    if let Some(o) = selection_box(scene, &selected, &painted.cards) {
        if many {
            haloed(o, theme::accent(theme::GROUP_ALPHA), window);
        }
        let locked = boxed.iter().all(|e| e.locked);
        let live = boxed.iter().any(|e| look.live == Some(e.id));
        if !boxed.is_empty() && !locked && !live && look.editing.is_none() {
            for corner in model::Corner::ALL {
                let at = o.handle(corner);
                handle(at, window);
                painted.handles.push((corner, at));
            }
        }
    }
    if let Some((id, near)) = look.magnets
        && let Some(e) = doc.element(id)
    {
        let r = geometry::krect(&geometry::element_rect(e));
        for side in [Side::Top, Side::Right, Side::Bottom, Side::Left] {
            let p = scene.kpoint(model::side_point(r, side));
            let d = if near == Some(side) { theme::MAGNET * 1.5 } else { theme::MAGNET };
            dot(p, d, theme::accent(if near == Some(side) { 1. } else { 0.8 }), window);
        }
    }
    if let Some(m) = look.marquee {
        let b = scene.bounds(&m);
        window.paint_quad(
            PaintQuad::new(b)
                .background(theme::accent(theme::MARQUEE_FILL))
                .border_widths(px(1.))
                .border_color(theme::accent(1.)),
        );
    }
    for g in look.guides {
        guide(scene, g, window);
    }
    if let Some(d) = look.draft {
        draft(scene, d, window);
    }
    if look.comments {
        pins(scene, look, painted, window, cx);
    }
    if look.hint {
        hint(scene, window, cx);
    }
}

/// The outline round a selection, in the window: one element's own, or
/// the box round several, each corner taking the corner of the outline it
/// shares (else the selection's least), so it stays concentric with what
/// it meets there.
pub fn selection_box(scene: &Scene<'_>, selected: &[&Element], cards: &[Id]) -> Option<Outline> {
    let outlines: Vec<Outline> = selected.iter().filter(|e| !e.is_arrow()).map(|e| outline(scene, e, cards)).collect();
    let first = *outlines.first()?;
    if outlines.len() == 1 {
        return Some(first);
    }
    let bounds = outlines.iter().skip(1).fold(first.bounds, |a, o| a.union(&o.bounds));
    let least = outlines
        .iter()
        .flat_map(|o| model::Corner::ALL.map(|c| o.corner(c)))
        .fold(px(f32::MAX), |a, b| a.min(b));
    let meets = |a: Point<Pixels>, b: Point<Pixels>| (a.x - b.x).abs() <= px(0.5) && (a.y - b.y).abs() <= px(0.5);
    let at = |corner: model::Corner| {
        let c = corner_point(bounds, corner);
        outlines.iter().find(|o| meets(corner_point(o.bounds, corner), c)).map_or(least, |o| o.corner(corner))
    };
    Some(Outline {
        bounds,
        radii: Corners {
            top_left: at(model::Corner::TopLeft),
            top_right: at(model::Corner::TopRight),
            bottom_right: at(model::Corner::BottomRight),
            bottom_left: at(model::Corner::BottomLeft),
        },
    })
}

pub fn corner_point(b: Bounds<Pixels>, corner: model::Corner) -> Point<Pixels> {
    match corner {
        model::Corner::TopLeft => b.origin,
        model::Corner::TopRight => point(b.origin.x + b.size.width, b.origin.y),
        model::Corner::BottomRight => point(b.origin.x + b.size.width, b.origin.y + b.size.height),
        model::Corner::BottomLeft => point(b.origin.x, b.origin.y + b.size.height),
    }
}

fn handle(c: Point<Pixels>, window: &mut Window) {
    let s = theme::HANDLE;
    window.paint_quad(
        PaintQuad::new(Bounds::new(point(c.x - px(s / 2.), c.y - px(s / 2.)), size(px(s), px(s))))
            .corner_radii(px(theme::HANDLE_RADIUS))
            .background(theme::white(1.))
            .border_widths(px(1.))
            .border_color(theme::accent(1.)),
    );
}

fn end_handle(c: Point<Pixels>, window: &mut Window) {
    let d = theme::END_HANDLE;
    window.paint_quad(
        PaintQuad::new(Bounds::new(point(c.x - px(d / 2.), c.y - px(d / 2.)), size(px(d), px(d))))
            .corner_radii(px(d / 2.))
            .background(theme::white(1.))
            .border_widths(px(1.))
            .border_color(theme::accent(1.)),
    );
}

fn dot(c: Point<Pixels>, d: f32, color: Hsla, window: &mut Window) {
    window.paint_quad(
        PaintQuad::new(Bounds::new(point(c.x - px(d / 2.), c.y - px(d / 2.)), size(px(d), px(d))))
            .corner_radii(px(d / 2.))
            .background(color),
    );
}

/// A snapping guide and the crosses at its ends.
fn guide(scene: &Scene<'_>, g: &Guide, window: &mut Window) {
    let color = theme::hex(theme::GUIDE, 1.);
    let (a, b) = match g.axis {
        Axis::X => (scene.point(g.at, g.from), scene.point(g.at, g.to)),
        Axis::Y => (scene.point(g.from, g.at), scene.point(g.to, g.at)),
    };
    let line = Bounds::new(
        point(a.x.min(b.x), a.y.min(b.y)),
        size((b.x - a.x).abs().max(px(1.)), (b.y - a.y).abs().max(px(1.))),
    );
    window.paint_quad(PaintQuad::new(line).background(color));
    for c in [a, b] {
        let arm = px(2.);
        let mut p = PathBuilder::stroke(px(1.));
        p.move_to(point(c.x - arm, c.y - arm));
        p.line_to(point(c.x + arm, c.y + arm));
        p.move_to(point(c.x + arm, c.y - arm));
        p.line_to(point(c.x - arm, c.y + arm));
        if let Ok(p) = p.build() {
            window.paint_path(p, color);
        }
    }
}

fn draft(scene: &Scene<'_>, d: &Draft, window: &mut Window) {
    match d {
        Draft::Box(kind, r) => {
            let b = scene.bounds(r);
            match kind {
                DraftBox::Frame => window.paint_quad(
                    PaintQuad::new(b)
                        .corner_radii(px(scene.len(theme::FRAME_RADIUS)))
                        .background(theme::white(theme::FRAME_FILL))
                        .border_widths(px(1.))
                        .border_color(theme::accent(1.)),
                ),
                DraftBox::Shape(kind) => outline_shape(
                    *kind,
                    b,
                    Some(theme::white(theme::SHAPE_FILL)),
                    Some((theme::white(theme::SHAPE_EDGE), scene.len(theme::SHAPE_STROKE).max(1.))),
                    window,
                ),
                DraftBox::Note => window.paint_quad(
                    PaintQuad::new(b)
                        .corner_radii(px(scene.len(theme::note_radius(r.w, r.h))))
                        .background(theme::hex(theme::note_colors(NoteColor::default()).paper, 1.))
                        .border_widths(px(1.))
                        .border_color(theme::white(theme::NOTE_EDGE)),
                ),
            }
        }
        Draft::Arrow(path) => arrow(scene, path, theme::white(theme::ARROW_ALPHA), window),
        Draft::Stroke(outline, color) => polygon(scene, outline, (0., 0.), theme::hex(color.0, theme::SKETCH_ALPHA), window),
    }
}

/// A frame title's band on screen: the title, and room for the AI button
/// after it when it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleBand {
    pub frame: Id,
    pub band: Bounds<Pixels>,
    /// The band crosses something else on the board: the title shows only
    /// on its chip, while the frame is selected or under the pointer.
    pub crowded: bool,
}

/// Frame titles as a paint placed them, kept while nothing they depend on
/// changes: the board (its version), the camera, where the canvas stands,
/// the frames selected or under the pointer, and the label's size. A clip
/// playing, or the pointer crossing open canvas, paints frame after frame
/// with all of that still; those paints place and measure no title again.
/// Each title's words are kept shaped as well, until they, their size or
/// their color change.
#[derive(Default)]
pub struct Titles {
    placed: Option<(Option<Placing>, Vec<TitleBand>)>,
    lines: TitleLines,
}

/// Frame titles' words as last shaped, with the color they were shaped in.
#[derive(Default)]
struct TitleLines(HashMap<Id, (Hsla, ShapedLine)>);

impl TitleLines {
    /// Frame `id`'s title `text` shaped at `size` in `color`, shaped again
    /// only when one of them changed since the last paint.
    fn line(&mut self, id: Id, text: &str, size: f32, color: Hsla, weight: FontWeight, window: &Window) -> &ShapedLine {
        let fresh = |(c, l): &(Hsla, ShapedLine)| *c == color && l.text.as_ref() == text && l.font_size == px(size);
        if !self.0.get(&id).is_some_and(fresh) {
            let line = window.text_system().shape_line(text.to_string().into(), px(size), &[run(text.len(), color, weight)]);
            self.0.insert(id, (color, line));
        }
        &self.0[&id].1
    }
}

/// What frame titles were placed for (see [`Titles`]).
#[derive(PartialEq)]
struct Placing {
    version: u64,
    camera: Camera,
    origin: Point<Pixels>,
    size: Size<Pixels>,
    shown: Vec<Id>,
    label: f32,
}

impl Titles {
    /// [`title_bands`] for this paint: the last paint's when it was for the
    /// same, else placed anew (always, for a scene without a version); and
    /// the titles' shaped words, kept for the frames placed.
    fn bands(&mut self, scene: &Scene<'_>, shown: &[Id], width: impl Fn(&Element) -> f32) -> (&[TitleBand], &mut TitleLines) {
        let placing = scene.version.map(|version| Placing {
            version,
            camera: scene.camera,
            origin: scene.origin,
            size: scene.size,
            shown: shown.to_vec(),
            label: theme::ui().label,
        });
        if placing.is_none() || self.placed.as_ref().is_none_or(|(was, _)| *was != placing) {
            let bands = title_bands(scene, shown, width);
            let placed: HashSet<Id> = bands.iter().map(|t| t.frame).collect();
            self.lines.0.retain(|id, _| placed.contains(id));
            self.placed = Some((placing, bands));
        }
        (self.placed.as_ref().map_or(&[], |(_, bands)| bands), &mut self.lines)
    }
}

/// What a frame title's band must not cross: every element in view but the
/// frame (an arrow by its path), in canvas units.
enum Obstacle {
    Box(Id, Rect),
    Path(Id, Vec<kurbo::Point>, f64),
}

impl Obstacle {
    fn crosses(&self, r: &Rect) -> bool {
        match self {
            Obstacle::Box(_, b) => b.intersects(r),
            Obstacle::Path(_, points, reach) => {
                let r = Rect::new(r.x - reach, r.y - reach, r.w + 2. * reach, r.h + 2. * reach);
                points.windows(2).any(|s| segment_crosses(s[0], s[1], &r))
            }
        }
    }

    fn id(&self) -> Id {
        match self {
            Obstacle::Box(id, _) | Obstacle::Path(id, _, _) => *id,
        }
    }
}

/// Whether the segment from `a` to `b` touches `r` (Liang–Barsky).
fn segment_crosses(a: kurbo::Point, b: kurbo::Point, r: &Rect) -> bool {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let (mut t0, mut t1) = (0f64, 1f64);
    for (p, q) in [(-dx, a.x - r.x), (dx, r.right() - a.x), (-dy, a.y - r.y), (dy, r.bottom() - a.y)] {
        if p == 0. {
            if q < 0. {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0. {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

/// Where each frame title stands this frame, with the room the AI button
/// takes on the frames in `shown` (selected or under the pointer). A
/// title is crowded when its band would cross another element, another
/// frame or a title already placed; the frames in `shown` claim their
/// place first. Frames narrower than [`theme::FRAME_TITLE_FROM`] on screen
/// have none.
pub fn title_bands(scene: &Scene<'_>, shown: &[Id], width: impl Fn(&Element) -> f32) -> Vec<TitleBand> {
    let ui = theme::ui();
    let line = ui.label * 1.25;
    let view = scene.view(64.);
    let obstacles: Vec<Obstacle> = scene
        .doc
        .elements()
        .iter()
        .filter(|e| geometry::bounds(e).intersects(&view))
        .map(|e| match model::arrow_path(scene.doc, e) {
            Some(path) => {
                let n = 24;
                let mut points: Vec<kurbo::Point> = (0..=n).map(|i| path.curve.eval(f64::from(i) / f64::from(n))).collect();
                points.extend(path.head);
                Obstacle::Path(e.id, points, model::ARROW_WIDTH / 2.)
            }
            None => Obstacle::Box(e.id, geometry::bounds(e)),
        })
        .collect();
    let mut frames: Vec<&Element> = scene
        .doc
        .elements()
        .iter()
        .filter(|e| e.is_frame() && geometry::bounds(e).intersects(&view))
        .filter(|e| f32::from(scene.bounds(&geometry::element_rect(e)).size.width) >= theme::FRAME_TITLE_FROM)
        .collect();
    frames.sort_by_key(|e| !shown.contains(&e.id));
    let mut bands: Vec<TitleBand> = Vec::with_capacity(frames.len());
    for e in frames {
        let b = scene.bounds(&geometry::element_rect(e));
        let sparkle = if shown.contains(&e.id) { theme::SPARKLE + theme::SPARKLE_GAP } else { 0. };
        let room = (f32::from(b.size.width) - sparkle).max(0.);
        let w = width(e).min(room) + sparkle;
        let band = Bounds::new(point(b.origin.x, b.origin.y - px(theme::FRAME_TITLE_GAP + line)), size(px(w), px(line)));
        let tl = scene.camera.to_canvas(f64::from(f32::from(band.origin.x - scene.origin.x)), f64::from(f32::from(band.origin.y - scene.origin.y)));
        let canvas = Rect::new(tl.0, tl.1, f64::from(w) / scene.zoom(), f64::from(line) / scene.zoom());
        let crowded = obstacles.iter().any(|o| o.id() != e.id && o.crosses(&canvas))
            || bands.iter().any(|t| !t.crowded && t.band.intersects(&band));
        bands.push(TitleBand { frame: e.id, band, crowded });
    }
    bands
}

/// A frame's title as it shows: its first line, or "Frame" when it has none.
fn frame_title(e: &Element) -> &str {
    match &e.kind {
        Kind::Frame(k) if !k.title.trim().is_empty() => k.title.lines().next().unwrap_or_default(),
        _ => "Frame",
    }
}

/// Each frame's title above its top-left corner, the same size at any
/// zoom, where it overprints nothing: a crowded title (see [`title_bands`])
/// waits for room (zooming in makes it), unless its frame is selected or
/// under the pointer, when it stands on a chip of the canvas's ground. The
/// AI button follows the title on those frames.
fn frame_titles(scene: &Scene<'_>, look: &Look<'_>, titles: &mut Titles, painted: &mut Painted, window: &mut Window, cx: &mut App) {
    let ui = theme::ui();
    let size_ = ui.label;
    let line = size_ * 1.25;
    let shown: Vec<Id> = look.selected.iter().copied().chain(look.hover.map(|(id, _)| id)).collect();
    let measure = |e: &Element| {
        let text = SharedString::from(frame_title(e).to_string());
        f32::from(window.text_system().shape_line(text.clone(), px(size_), &[run(text.len(), theme::white(1.), ui.medium)]).width)
    };
    let (bands, lines) = titles.bands(scene, &shown, measure);
    for &t in bands {
        let Some(e) = scene.doc.element(t.frame) else { continue };
        let selected = look.selected.contains(&e.id);
        let shown = shown.contains(&e.id);
        if t.crowded && !shown {
            continue;
        }
        let color = if selected { theme::accent(1.) } else { theme::white(theme::FRAME_TITLE_ALPHA) };
        let sparkle_room = if shown { theme::SPARKLE + theme::SPARKLE_GAP } else { 0. };
        let room = (f32::from(t.band.size.width) - sparkle_room).max(0.);
        if t.crowded {
            let pad = ui.space.sm;
            let chip = Bounds::new(
                point(t.band.origin.x - px(pad), t.band.origin.y - px(ui.space.hair)),
                size(t.band.size.width + px(2. * pad), t.band.size.height + px(2. * ui.space.hair)),
            );
            window.paint_quad(PaintQuad::new(chip).corner_radii(px(ui.radius.sm)).background(theme::hex(theme::CANVAS, 0.92)));
        }
        let top = t.band.origin.y;
        let words = lines.line(e.id, frame_title(e), size_, color, ui.medium, window);
        fading_line(words, Bounds::new(t.band.origin, size(px(room), px(line))), window, cx);
        if shown {
            let s = theme::SPARKLE;
            let at = point(t.band.origin.x + px(room + theme::SPARKLE_GAP), top + px((line - s) / 2.));
            let bounds = Bounds::new(at, size(px(s), px(s)));
            let lit = look.sparkle_hover == Some(e.id);
            let ink = if lit { ui.accent } else { theme::SPARKLE_INK };
            if let Some(image) = pm_shell::symbol::rasterize("sparkles", s, pm_shell::symbol::Weight::Medium, ink, window.scale_factor()) {
                window.paint_layer(bounds, |window| {
                    let _ = window.paint_image(bounds, bounds, Corners::default(), 0., image, 0, false);
                });
            }
            painted.sparkles.push((e.id, bounds.dilate(px((theme::SPARKLE_HIT - s) / 2.))));
        }
    }
}

/// Where a thread is pinned, on the canvas.
pub fn pin_point(doc: &Document, c: &Comment) -> Option<(f64, f64)> {
    anchor_point(doc, &c.on)
}

/// The canvas point an anchor names; none when its element is gone.
pub fn anchor_point(doc: &Document, on: &Anchor) -> Option<(f64, f64)> {
    match on {
        Anchor::Canvas { x, y, .. } => Some((*x, *y)),
        Anchor::Element { element, x, y, .. } => {
            let e = doc.element(*element)?;
            Some((e.x + e.w * x, e.y + e.h * y))
        }
    }
}

/// Which of a pin's corners is its tail: the square one, resting on the
/// point or the edge it names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tail {
    BottomLeft,
    TopLeft,
    BottomRight,
}

/// A pin's disc for a thread pinned at window point `at`, and its tail. A
/// loose pin's disc stands above and right of its point. One on an element
/// (`on`, its box on screen) stands outside it, its tail on the edge nearest
/// the point, so it never covers what the element shows. A frame's shows
/// nothing where it was pressed, so its pin keeps the point, lifted clear of
/// the title over the frame.
pub fn pin_place(at: Point<Pixels>, on: Option<(Bounds<Pixels>, bool)>) -> (Bounds<Pixels>, Tail) {
    let d = theme::PIN;
    let disc = |x: f32, y: f32| Bounds::new(point(px(x), px(y)), size(px(d), px(d)));
    let (ax, ay) = (f32::from(at.x), f32::from(at.y));
    let Some((b, frame)) = on else { return (disc(ax, ay - d), Tail::BottomLeft) };
    let (l, t, r, bt) = (f32::from(b.left()), f32::from(b.top()), f32::from(b.right()), f32::from(b.bottom()));
    if frame {
        let title = f32::from(crate::comments::with_title(b, true).top());
        let y = if ay - d < t { ay.min(title) } else { ay };
        return (disc(ax, y - d), Tail::BottomLeft);
    }
    let (x, y) = (ax.clamp(l, r.max(l)), ay.clamp(t, bt.max(t)));
    let to = [y - t, r - x, bt - y, x - l];
    let side = (0..4).fold(0, |best, i| if to[i] < to[best] - TIE { i } else { best });
    match side {
        0 => (disc(x, t - d), Tail::BottomLeft),
        1 => (disc(r, y - d), Tail::BottomLeft),
        2 => (disc(x, bt), Tail::TopLeft),
        _ => (disc(l - d, y - d), Tail::BottomRight),
    }
}

/// How much nearer (screen points) another edge must be before a pin leaves
/// the first of top, right, bottom and left: a point as near two edges keeps
/// its pin on one as its element moves or the zoom changes.
const TIE: f32 = 0.5;

/// Where thread pinned at `on` shows its pin on screen, and its tail.
fn pin_on(scene: &Scene<'_>, on: &Anchor) -> Option<(Bounds<Pixels>, Tail)> {
    let (x, y) = anchor_point(scene.doc, on)?;
    let element = match on {
        Anchor::Element { element, .. } => {
            let e = scene.doc.element(*element)?;
            Some((scene.bounds(&Rect::new(e.x, e.y, e.w, e.h)), e.is_frame()))
        }
        Anchor::Canvas { .. } => None,
    };
    Some(pin_place(scene.point(x, y), element))
}

/// What a pin shows.
enum Mark {
    /// The first author's initial.
    Initial(String),
    /// The agent wrote it.
    Agent,
    /// The thread is resolved.
    Resolved,
}

fn initial(name: &str) -> String {
    name.chars().next().map(|ch| ch.to_uppercase().collect()).unwrap_or_else(|| "·".into())
}

/// Comment threads' pins: the first author's initial (the agent's
/// sparkle) on a dark disc, the open thread's on the accent. Resolved
/// threads pin only while the person shows them, dimmed, with a check. A
/// comment being written shows where it goes.
fn pins(scene: &Scene<'_>, look: &Look<'_>, painted: &mut Painted, window: &mut Window, cx: &mut App) {
    let view = scene.view(32.);
    for c in scene.doc.comments() {
        let open = look.open_comment == Some(c.id);
        if c.resolved && !open && !look.show_resolved {
            continue;
        }
        let Some((x, y)) = pin_point(scene.doc, c) else { continue };
        if !view.contains(x, y) {
            continue;
        }
        let Some((b, tail)) = pin_on(scene, &c.on) else { continue };
        let author = c.messages.first().map(|m| &m.author);
        let mark = if c.resolved && !open {
            Mark::Resolved
        } else if author.is_some_and(|a| a.kind == pm_storyboard::AuthorKind::Agent) {
            Mark::Agent
        } else {
            Mark::Initial(author.map_or_else(|| "·".into(), |a| initial(&a.name)))
        };
        pin(b, tail, open, mark, window, cx);
        painted.pins.push((c.id, b));
    }
    if let Some((on, name)) = look.new_pin
        && let Some((b, tail)) = pin_on(scene, on)
    {
        pin(b, tail, true, Mark::Initial(initial(name)), window, cx);
    }
}

fn pin(b: Bounds<Pixels>, tail: Tail, open: bool, mark: Mark, window: &mut Window, cx: &mut App) {
    let ui = theme::ui();
    let (round, square) = (px(theme::PIN / 2.), px(ui.space.hair));
    let resolved = matches!(mark, Mark::Resolved);
    let mut corners = Corners::all(round);
    match tail {
        Tail::BottomLeft => corners.bottom_left = square,
        Tail::TopLeft => corners.top_left = square,
        Tail::BottomRight => corners.bottom_right = square,
    }
    let (fill, edge) = match (open, resolved) {
        (true, _) => (theme::accent(1.), theme::white(0.)),
        (false, true) => (theme::hex(0x1c1c1e, 0.72), theme::white(0.1)),
        (false, false) => (theme::hex(0x1c1c1e, 1.), theme::white(0.16)),
    };
    window.paint_quad(PaintQuad::new(b).corner_radii(corners).background(fill).border_widths(px(1.)).border_color(edge));
    let glyph = |name: &str, s: f32, ink: u32, window: &mut Window| {
        if let Some(image) = pm_shell::symbol::rasterize(name, s, pm_shell::symbol::Weight::Semibold, ink, window.scale_factor()) {
            let s = px(s);
            let g = Bounds::new(point(b.center().x - s / 2., b.center().y - s / 2.), size(s, s));
            let _ = window.paint_image(g, g, Corners::default(), 0., image, 0, false);
        }
    };
    match mark {
        Mark::Agent => glyph("sparkles", 12., 0xffffff, window),
        Mark::Resolved => glyph("checkmark", 10., 0x9a9a9c, window),
        Mark::Initial(text) => {
            let text: SharedString = text.into();
            let line_h = px(ui.minimum + 2.);
            let line = window
                .text_system()
                .shape_line(text.clone(), px(ui.minimum), &[run(text.len(), theme::white(0.95), ui.medium)]);
            let _ = line.paint(
                point(b.center().x - line.width / 2., b.center().y - line_h / 2.),
                line_h,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// The empty board's one line.
fn hint(scene: &Scene<'_>, window: &mut Window, cx: &mut App) {
    let ui = theme::ui();
    let text: SharedString = HINT.into();
    let line = window
        .text_system()
        .shape_line(text.clone(), px(ui.reading), &[run(text.len(), theme::hex(ui.muted, 1.), ui.regular)]);
    let h = px(ui.reading * ui.reading_leading);
    let c = scene.whole().center();
    let _ = line.paint(point(c.x - line.width / 2., c.y - h / 2.), h, TextAlign::Left, None, window, cx);
}

/// What the empty board says: what it takes, and the note's key.
pub const HINT: &str = "Drop files or paste a YouTube link. Press N to add a note.";

/// Whether the empty board's hint shows: nothing on the board, not even a
/// thread's pin (a resolved one counts while resolved pins show).
pub fn shows_hint(doc: &Document, show_resolved: bool) -> bool {
    doc.elements().is_empty() && !doc.comments().iter().any(|c| !c.resolved || show_resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use pm_storyboard::{Author, Frame, Note, Op, Text};

    fn p(x: f64, y: f64) -> kurbo::Point {
        kurbo::Point::new(x, y)
    }

    fn screen_box(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_pin_on_an_element_stands_outside_it_on_the_edge_nearest_its_point() {
        let note = screen_box(100., 100., 300., 300.);
        let d = px(theme::PIN);
        let cases = [
            ((346., 154.), Tail::BottomLeft, point(px(346.), px(100.) - d)),
            ((380., 250.), Tail::BottomLeft, point(px(400.), px(250.) - d)),
            ((200., 390.), Tail::TopLeft, point(px(200.), px(400.))),
            ((110., 250.), Tail::BottomRight, point(px(100.) - d, px(250.) - d)),
        ];
        for ((x, y), tail, origin) in cases {
            let (b, t) = pin_place(point(px(x), px(y)), Some((note, false)));
            assert_eq!((t, b.origin), (tail, origin), "pin pressed at {x},{y}");
            assert!(!b.intersects(&note), "the pin at {x},{y} covers its element: {b:?}");
        }
        // As near the top as the right: the top, wherever the note stands.
        for dy in [0., 0.3, 10.7, 333.33] {
            let moved = screen_box(100., 100. + dy, 300., 300.);
            let (_, tail) = pin_place(point(px(346.), px(154. + dy - 0.2)), Some((moved, false)));
            assert_eq!(tail, Tail::BottomLeft);
            let (b, _) = pin_place(point(px(346.), px(154. + dy + 0.2)), Some((moved, false)));
            assert_eq!(b.bottom(), moved.top(), "a tie stays on the top edge at {dy}");
        }
    }

    #[test]
    fn a_loose_pin_keeps_its_point_and_a_frames_clears_its_title() {
        let d = px(theme::PIN);
        let (b, tail) = pin_place(point(px(50.), px(60.)), None);
        assert_eq!((b.origin, tail), (point(px(50.), px(60.) - d), Tail::BottomLeft));
        let frame = screen_box(0., 100., 600., 400.);
        let (inside, _) = pin_place(point(px(300.), px(300.)), Some((frame, true)));
        assert_eq!(inside.origin, point(px(300.), px(300.) - d));
        let title = crate::comments::with_title(frame, true).top();
        let (top, _) = pin_place(point(px(40.), px(100.)), Some((frame, true)));
        assert_eq!(top.bottom(), title, "a pin on a frame's top edge stands over its title");
    }

    #[test]
    fn segments_cross_a_box_they_pass_through_and_miss_one_they_pass() {
        let r = Rect::new(0., 0., 10., 10.);
        assert!(segment_crosses(p(-5., 5.), p(15., 5.), &r));
        assert!(segment_crosses(p(5., 5.), p(6., 6.), &r));
        assert!(segment_crosses(p(-10., -10.), p(20., 20.), &r));
        assert!(!segment_crosses(p(-5., 15.), p(15., 15.), &r));
        assert!(!segment_crosses(p(-10., 0.), p(0., -10.), &Rect::new(1., 1., 10., 10.)));
    }

    fn board(elements: Vec<Element>) -> Document {
        let mut doc = Document::new("Titles");
        let ops: Vec<Op> = elements.into_iter().map(|element| Op::Add { element, index: None }).collect();
        doc.apply(&ops).unwrap();
        doc
    }

    fn frame(doc_id: &str, x: f64, y: f64, w: f64, h: f64) -> Element {
        Element::new(Id::parse(doc_id).unwrap(), x, y, w, h, Kind::Frame(Frame { title: "Opening".into(), ..Default::default() }))
    }

    fn bands(doc: &Document, zoom: f64, shown: &[Id]) -> Vec<TitleBand> {
        let scene = Scene {
            doc,
            version: None,
            camera: Camera { x: -100., y: -400., zoom },
            origin: Point::default(),
            size: size(px(1440.), px(900.)),
        };
        title_bands(&scene, shown, |_| 60.)
    }

    #[test]
    fn frame_titles_are_placed_once_while_nothing_they_stand_among_changes() {
        let doc = board(vec![frame("Frame001", 0., 0., 800., 600.), frame("Frame002", 0., 700., 800., 600.)]);
        let measured = std::cell::Cell::new(0);
        let width = |_: &Element| {
            measured.set(measured.get() + 1);
            60.
        };
        let scene = |version, zoom| Scene {
            doc: &doc,
            version,
            camera: Camera { x: -100., y: -400., zoom },
            origin: Point::default(),
            size: size(px(1440.), px(900.)),
        };
        let mut titles = Titles::default();
        let placed = titles.bands(&scene(Some(1), 0.5), &[], width).0.to_vec();
        assert_eq!(measured.take(), 2);
        // A clip's next frame: the same titles, none measured or placed again.
        assert_eq!(titles.bands(&scene(Some(1), 0.5), &[], width).0, placed);
        assert_eq!(measured.take(), 0);
        // The board changes, the camera moves, a frame is selected: placed anew.
        titles.bands(&scene(Some(2), 0.5), &[], width);
        titles.bands(&scene(Some(2), 0.6), &[], width);
        titles.bands(&scene(Some(2), 0.6), &[Id::parse("Frame001").unwrap()], width);
        assert_eq!(measured.take(), 6);
        // A picture for an agent keeps nothing.
        titles.bands(&scene(None, 0.6), &[], width);
        titles.bands(&scene(None, 0.6), &[], width);
        assert_eq!(measured.take(), 4);
    }

    #[test]
    fn a_heading_close_over_a_frame_crowds_its_title_when_zoomed_out_only() {
        let heading = Element::new(Id::parse("Heading1").unwrap(), 0., -140., 900., 52., Kind::Text(Text { text: "Powermove Storyboard: Ent".into(), size: 40., ..Default::default() }));
        let doc = board(vec![frame("Frame001", 0., -24., 800., 900.), heading]);
        // At 11 % the band reaches 190 units above the frame, over the heading.
        assert!(bands(&doc, 0.11, &[])[0].crowded);
        // At working scale it stands in the 64 units between them.
        assert!(!bands(&doc, 0.5, &[])[0].crowded);
    }

    #[test]
    fn frames_stacked_close_crowd_the_lower_title_and_spare_the_upper() {
        let doc = board(vec![frame("Upper001", 0., 0., 800., 400.), frame("Lower001", 0., 440., 800., 400.)]);
        let at = |zoom| bands(&doc, zoom, &[]).into_iter().map(|t| (t.frame.to_string(), t.crowded)).collect::<Vec<_>>();
        assert_eq!(at(0.2), vec![("Upper001".into(), false), ("Lower001".into(), true)]);
        assert_eq!(at(1.), vec![("Upper001".into(), false), ("Lower001".into(), false)]);
    }

    #[test]
    fn an_arrow_crowds_a_title_only_where_its_path_runs() {
        use pm_storyboard::{Arrow, ArrowStyle, End};
        let arrow = |id: &str, from: (f64, f64), to: (f64, f64)| {
            let k = Kind::Arrow(Arrow { from: End::point(from.0, from.1), to: End::point(to.0, to.1), style: ArrowStyle::Straight, label: None, color: None });
            Element::new(Id::parse(id).unwrap(), 0., 0., 0., 0., k)
        };
        // A diagonal whose box covers the band but whose path passes it by.
        let past = board(vec![frame("Frame001", 0., 0., 800., 400.), arrow("Arrow001", (-200., 300.), (300., -200.))]);
        assert!(!bands(&past, 1., &[])[0].crowded);
        // One through the band.
        let through = board(vec![frame("Frame001", 0., 0., 800., 400.), arrow("Arrow001", (-100., -10.), (300., -10.))]);
        assert!(bands(&through, 1., &[])[0].crowded);
    }

    #[test]
    fn the_hint_leaves_a_board_with_a_loose_comment() {
        let mut doc = Document::new("Empty");
        assert!(shows_hint(&doc, false));
        let id = doc.fresh_id();
        doc.apply(&[Op::Comment { on: Anchor::canvas(10., 10.), text: "Open here".into(), author: Author::person("Jude"), id: Some(id), message: None, at: None }]).unwrap();
        assert!(!shows_hint(&doc, false));
        doc.apply(&[Op::Resolve { comment: id, resolved: true }]).unwrap();
        assert!(shows_hint(&doc, false));
        assert!(!shows_hint(&doc, true));
        let note = Element::new(doc.fresh_id(), 0., 0., 100., 100., Kind::Note(Note::default()));
        doc.apply(&[Op::Add { element: note, index: None }]).unwrap();
        assert!(!shows_hint(&doc, false));
        assert_eq!(HINT, "Drop files or paste a YouTube link. Press N to add a note.");
    }

    #[test]
    fn arrowheads_stay_legible_zoomed_out() {
        let own = model::head_length(model::ARROW_WIDTH);
        assert_eq!(head_on_screen(1., 400.), own);
        assert_eq!(head_on_screen(4., 400.), own);
        let zoom = 0.11;
        assert!((head_on_screen(zoom, 4000.) * zoom - ARROW_HEAD_MIN).abs() < 1e-9);
        // Never more than half a short arrow, nor shorter than the model's own.
        assert_eq!(head_on_screen(zoom, 100.), 50.);
        assert_eq!(head_on_screen(zoom, 10.), own);
    }

    fn scene_at(doc: &Document, zoom: f64) -> Scene<'_> {
        Scene { doc, version: None, camera: Camera { x: 0., y: 0., zoom }, origin: Point::default(), size: size(px(1440.), px(900.)) }
    }

    fn image(id: &str, x: f64, y: f64, w: f64, h: f64) -> Element {
        let media = pm_storyboard::Media { path: "/tmp/still.png".into(), ..Default::default() };
        Element::new(Id::parse(id).unwrap(), x, y, w, h, Kind::Image(pm_storyboard::Image { media, ..Default::default() }))
    }

    #[test]
    fn outlines_are_concentric_with_what_they_surround() {
        let note = Element::new(Id::parse("Note0001").unwrap(), 0., 0., 240., 240., Kind::Note(Note::default()));
        let doc = board(vec![frame("Frame001", -40., -40., 800., 600.), note, image("Image001", 300., 0., 160., 90.)]);
        let scene = scene_at(&doc, 2.);
        let ui = theme::ui();
        let el = |id: &str| doc.element(Id::parse(id).unwrap()).unwrap();
        // A note's outline stands the pad outside it; its corner is the
        // note's on-screen corner plus that pad.
        let o = outline(&scene, el("Note0001"), &[]);
        let card = scene.len(theme::note_radius(240., 240.));
        assert_eq!(card, 2. * ui.radius.lg);
        assert_eq!(o.bounds, padded(scene.bounds(&Rect::new(0., 0., 240., 240.)), theme::SELECTION_PAD));
        assert_eq!(o.radii, Corners::all(px(ui.radius.around(card, theme::SELECTION_PAD))));
        assert_eq!(ui.radius.nested(f32::from(o.radii.top_left), theme::SELECTION_PAD), card);
        // A frame is outlined flush, on its own corner, which zooms.
        let f = outline(&scene, el("Frame001"), &[]);
        assert_eq!(f.bounds, scene.bounds(&Rect::new(-40., -40., 800., 600.)));
        assert_eq!(f.radii, Corners::all(px(scene.len(theme::FRAME_RADIUS))));
        // A picture is square, and so is its outline.
        assert_eq!(outline(&scene, el("Image001"), &[]).radii, Corners::all(px(0.)));
    }

    #[test]
    fn a_selection_box_takes_each_corner_from_the_outline_it_meets() {
        let a = Element::new(Id::parse("NoteAaaa").unwrap(), 0., 0., 100., 100., Kind::Note(Note::default()));
        let b = Element::new(Id::parse("NoteBbbb").unwrap(), 200., 0., 100., 100., Kind::Note(Note::default()));
        let doc = board(vec![a, b, image("Image001", 0., 300., 100., 50.)]);
        let scene = scene_at(&doc, 1.);
        let selected: Vec<&Element> = doc.elements().iter().collect();
        let o = selection_box(&scene, &selected, &[]).expect("a box round three");
        let ring = px(theme::ui().radius.around(12., theme::SELECTION_PAD));
        assert_eq!((o.radii.top_left, o.radii.top_right), (ring, ring));
        // The bottom corners meet no outline (the picture stands inside
        // the notes' pad): they take the least corner, the picture's.
        assert_eq!((o.radii.bottom_left, o.radii.bottom_right), (px(0.), px(0.)));
        // Handles sit on the arc halfway round a rounded corner, and on a
        // square corner itself.
        let tl = o.handle(model::Corner::TopLeft);
        let inset = f32::from(ring) * (1. - std::f32::consts::FRAC_1_SQRT_2);
        assert!((f32::from(tl.x - o.bounds.origin.x) - inset).abs() < 1e-3);
        assert!((f32::from(tl.y - o.bounds.origin.y) - inset).abs() < 1e-3);
        assert_eq!(o.handle(model::Corner::BottomLeft), corner_point(o.bounds, model::Corner::BottomLeft));
    }

    #[test]
    fn notes_read_quietly_on_their_papers() {
        fn luminance(c: Rgba) -> f32 {
            let l = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * l(c.red) + 0.7152 * l(c.green) + 0.0722 * l(c.blue)
        }
        for color in crate::style::COLORS {
            let p = theme::note_colors(color);
            let (ink, paper) = (luminance(p.ink), luminance(rgb(p.paper)));
            let contrast = (ink + 0.05) / (paper + 0.05);
            assert!(contrast >= 11., "{color:?}: {contrast:.1}:1");
        }
    }

    #[test]
    fn large_type_sets_tighter_than_body_type() {
        let dense = theme::ui().dense_leading;
        assert_eq!(theme::text_leading(12.), dense);
        assert_eq!(theme::text_leading(16.), dense);
        assert!(theme::text_leading(24.) < dense && theme::text_leading(24.) > theme::text_leading(40.));
        assert!((theme::text_leading(40.) - 1.15).abs() < 1e-6);
        assert_eq!(theme::text_leading(96.), theme::text_leading(40.));
    }

    #[test]
    fn a_narrow_clip_carries_one_small_mark_while_it_has_room() {
        let tile = |w: f32, h: f32| Bounds::new(point(px(100.), px(40.)), size(px(w), px(h)));
        let mark = compact_badge(tile(96., 54.)).expect("a 96 × 54 tile has room");
        assert_eq!(mark, Bounds::new(point(px(173.), px(45.)), size(px(18.), px(18.))));
        assert!(compact_badge(tile(36., 20.)).is_none());
        assert!(compact_badge(tile(28., 28.)).is_some() && compact_badge(tile(27., 40.)).is_none());
    }

    #[test]
    fn a_sketch_is_drawn_anew_when_any_point_of_it_moves() {
        use pm_storyboard::{Sketch, Stroke};
        let id = Id::random();
        let sketch = |middle: [f64; 3]| {
            let stroke = Stroke {
                points: vec![[0., 0., 0.5], [10., 2., 0.5], middle, [30., 2., 0.5], [40., 0., 0.5]],
                color: Color(0xffffff),
                width: 4.,
                extra: Default::default(),
            };
            Element::new(id, 0., 0., 40., 40., Kind::Sketch(Sketch { strokes: vec![stroke] }))
        };
        let mut sketches = Sketches::default();
        let mut drawn = |e: &Element| {
            let Kind::Sketch(k) = &e.kind else { unreachable!() };
            sketches.outlines(e, &k.strokes)
        };
        let still = sketch([20., 0., 0.5]);
        let first = drawn(&still);
        // Painted again as it was, it draws the outlines it kept.
        assert!(Arc::ptr_eq(&first, &drawn(&still)));
        // An agent moves a point in the middle, or presses it harder: the
        // outline is the stroke's as it now stands.
        for middle in [[20., 30., 0.5], [20., 0., 0.9]] {
            let moved = sketch(middle);
            let Kind::Sketch(k) = &moved.kind else { unreachable!() };
            let outline = freehand::outline(&k.strokes[0].points, &freehand::Options::stored(4.));
            assert_eq!(drawn(&moved)[0], outline);
        }
    }
}
