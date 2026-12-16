//! The storyboard's AI on the canvas. Generate Image… (the bar's + menu)
//! asks for a prompt in the comment field's Liquid Glass, above the bar,
//! naming the image model that will make it: Return makes the image in the
//! free place nearest the view's centre, Escape puts the field away. A
//! frame's AI button names that model too while the pointer is on it.
//! When the board's image model can't make images now, either opens the
//! AI's choice and says why instead. While the host makes a frame's redraw
//! or a new image, the frame (or the place the image will land) shimmers
//! and a ring turns round its AI button; pressing the button then stops the
//! work. A redraw lands over its frame as one undo step and leaves the
//! selection be; a new image lands selected and in view. What went wrong
//! shows above the bar a while.
use crate::{
    camera::Rect,
    canvas::{Canvas, CanvasEvent, ease},
    chrome,
    comments::{CANCEL, FIELD, GlassField, SUBMIT},
    geometry::{self, P},
    paint::{self, Painted, Scene},
    theme,
};
use gpui::{prelude::*, *};
use pm_storyboard::{DEFAULT_IMAGE_MODEL, Document, Element, End, Generated, Id, Kind, Media, Op, flow, geometry as model};
use std::{collections::HashSet, path::PathBuf, time::Duration};

/// Generate Image…'s field: wider than a comment's, never wider than the view.
const PROMPT_WIDTH: f64 = 420.;
const PROMPT_LEAST: f64 = 240.;
/// The gap between the bar and what stands above it.
const ABOVE: f32 = 8.;
/// The field rises 4 points into place as it fades in (the brief's comment
/// input), and a notice fades in and out, each over 180 ms.
const RISE: f32 = 4.;
const FADE_SECONDS: f64 = 0.18;
/// How long a notice stays.
const NOTICE_SECONDS: f64 = 6.;
/// A shimmer: its light crosses the frame in 1.2 s, rests 0.5 s and comes
/// again. The band is 40 % of the frame's width (at least 48 points).
const SWEEP_SECONDS: f64 = 1.2;
const REST_SECONDS: f64 = 0.5;
const BAND: f32 = 0.4;
const BAND_LEAST: f32 = 48.;
const BAND_ALPHA: f32 = 0.08;
/// The working button: a disc round the AI symbol, its track and the arc
/// turning on it once a second. The arc is dots this many degrees apart,
/// close enough to read as one stroke with round ends.
const DISC: f32 = 22.;
const RING: f32 = 1.5;
const ARC_DEGREES: f32 = 100.;
const DOT_DEGREES: f32 = 2.;
const TURN_SECONDS: f64 = 1.;
const TRACK_ALPHA: f32 = 0.12;
/// The ground of the disc and the notice: the inset card's.
const CARD: u32 = 0x1c1c1e;
const CARD_RADIUS: f32 = 12.;
/// An image Generate Image… makes is this long on its long side, as a
/// dropped picture is.
pub const LONG: f64 = 480.;
/// The most words of a frame a redraw's prompt carries.
const WORDS: usize = 600;

/// What can make the board's images, as its host knows: each image model
/// it could use, with the name the canvas gives it before a redraw or
/// Generate Image… spends anything, and why it can't make one now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageMakers {
    pub models: Vec<ImageMaker>,
    /// The catalogue has been read (or couldn't be): a model it doesn't
    /// list can't make images. Until then, one it doesn't list isn't known.
    pub read: bool,
    /// Why the catalogue's models can't be used, when it couldn't be read.
    pub unlisted: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageMaker {
    /// What a board names (`model.image`).
    pub id: String,
    /// `GPT Image 2.6 Sunburst`, or `ChatGPT` for ChatGPT's images.
    pub name: String,
    /// Why it can't make an image now; none when it can.
    pub unavailable: Option<String>,
}

/// The board's image model, as the canvas speaks of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Maker {
    /// It makes the images: its name.
    Ready(String),
    /// Not known yet: the catalogue is still being read.
    Unknown,
    /// It can't make images now: why.
    Blocked(String),
}

impl ImageMakers {
    /// Who makes the images of a board whose image model is `id`.
    pub fn maker(&self, id: &str) -> Maker {
        match self.models.iter().find(|m| m.id == id) {
            Some(ImageMaker { unavailable: Some(why), .. }) => Maker::Blocked(why.clone()),
            Some(m) => Maker::Ready(m.name.clone()),
            None if !self.read => Maker::Unknown,
            None => Maker::Blocked(self.unlisted.clone().unwrap_or_else(|| "This storyboard’s image model isn’t available now.".into())),
        }
    }

    /// Whether the AI's choice says `why` over the images it greys: a
    /// listed model's reason, or why the catalogue couldn't be read.
    pub fn says(&self, why: &str) -> bool {
        self.unlisted.as_deref() == Some(why) || self.models.iter().any(|m| m.unavailable.as_deref() == Some(why))
    }
}

/// What the AI is making, and Generate Image…'s field.
pub(crate) struct Ai {
    field: Option<GlassField>,
    /// When the field opened, while it is open.
    prompting: Option<f64>,
    working: Vec<Working>,
    /// Each working button as last painted (window points).
    pub(crate) buttons: Vec<(Id, Bounds<Pixels>)>,
    notice: Option<Notice>,
    /// The image landing now: it leaves the selection as it is.
    pub(crate) landing: Option<Id>,
    /// What can make the board's images, as the host last said.
    pub(crate) makers: ImageMakers,
}

struct Working {
    id: Id,
    /// Where a new image will land, in canvas units; none while a frame is
    /// redrawn.
    place: Option<Rect>,
    prompt: String,
    since: f64,
}

struct Notice {
    text: String,
    since: f64,
    leaving: Option<f64>,
}

impl Ai {
    pub(crate) fn new(window: &Window, cx: &mut Context<Canvas>) -> Self {
        Self {
            field: GlassField::new(window, "Image prompt", Canvas::prompt_event, cx),
            prompting: None,
            working: Vec::new(),
            buttons: Vec::new(),
            notice: None,
            landing: None,
            makers: ImageMakers::default(),
        }
    }
}

impl Canvas {
    /// Shows the AI at work on `id` until [`Canvas::stop_working`]:
    /// redrawing that frame, or making an image from `prompt` to land in
    /// `place` (canvas units), which comes into view.
    pub fn start_working(&mut self, id: Id, place: Option<Rect>, prompt: &str, cx: &mut Context<Self>) {
        self.ai.working.retain(|w| w.id != id);
        let since = self.now();
        self.ai.working.push(Working { id, place, prompt: prompt.trim().to_owned(), since });
        if let Some(place) = place {
            self.reveal(place, cx);
        }
        cx.notify();
    }

    /// The AI is done with `id`: it made the image, failed or was
    /// stopped. A `failure` (a sentence) shows above the bar a while.
    pub fn stop_working(&mut self, id: Id, failure: Option<String>, cx: &mut Context<Self>) {
        self.ai.working.retain(|w| w.id != id);
        self.ai.buttons.retain(|(b, _)| *b != id);
        if let Some(text) = failure {
            self.notice(text, cx);
        }
        cx.notify();
    }

    /// Whether the AI is at work on `id`.
    pub fn is_working(&self, id: Id) -> bool {
        self.ai.working.iter().any(|w| w.id == id)
    }

    /// Shows `text` above the bar for a few seconds (a press puts it away).
    pub fn notice(&mut self, text: String, cx: &mut Context<Self>) {
        let since = self.now();
        self.ai.notice = Some(Notice { text, since, leaving: None });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs_f64(NOTICE_SECONDS)).await;
            let _ = this.update(cx, |c, cx| {
                if c.ai.notice.as_ref().is_some_and(|n| n.since == since) {
                    c.dismiss_notice(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        let now = self.now();
        if let Some(n) = self.ai.notice.as_mut()
            && n.leaving.is_none()
        {
            n.leaving = Some(now);
            cx.notify();
        }
    }

    /// Where the board keeps the pictures it makes: a folder beside its file.
    pub fn media_folder(&self, cx: &App) -> PathBuf {
        let board = self.board.read(cx);
        crate::import::media_folder(board.path(), board.name())
    }

    /// Puts an image the AI made on the board as the person's edit, one
    /// undo step (`ops` from [`redraw_ops`] or [`generated_ops`]); what is
    /// selected stays selected. Whether it landed.
    pub fn land(&mut self, ops: Vec<Op>, cx: &mut Context<Self>) -> bool {
        self.ai.landing = ops.iter().find_map(|op| match op {
            Op::Add { element, .. } => Some(element.id),
            _ => None,
        });
        let landed = self.apply(ops, None, cx).is_some();
        if !landed {
            self.ai.landing = None;
        }
        landed
    }

    /// What can make images now, as the host says (`ImageMakers`).
    pub fn set_image_makers(&mut self, makers: ImageMakers, cx: &mut Context<Self>) {
        if self.ai.makers != makers {
            self.ai.makers = makers;
            cx.notify();
        }
    }

    /// Who makes this board's images: its image model, or the one a board
    /// that names none uses.
    pub fn image_maker(&self, cx: &App) -> Maker {
        let doc = self.board.read(cx).doc();
        self.ai.makers.maker(doc.model.as_ref().map_or(DEFAULT_IMAGE_MODEL, |m| m.image_model()))
    }

    /// The board's images can't be made now: opens the AI's choice, whose
    /// Images say why over what they grey. Why is said above the bar only
    /// when the choice can't say it (a model it doesn't list) or there is
    /// no bar to open it from.
    pub fn choose_images(&mut self, why: String, cx: &mut Context<Self>) {
        let anchor = self.chrome.as_ref().map(|chrome| chrome.model_anchor());
        if anchor.is_none() || !self.ai.makers.says(&why) {
            self.notice(sentence(why), cx);
        }
        if let Some(anchor) = anchor {
            cx.emit(CanvasEvent::Model { anchor });
        }
    }

    /// Frame `frame`'s AI button: its redraw, or the choice when the
    /// board's images can't be made now.
    pub(crate) fn ask_redraw(&mut self, frame: Id, cx: &mut Context<Self>) {
        match self.image_maker(cx) {
            Maker::Blocked(why) => self.choose_images(why, cx),
            Maker::Ready(_) | Maker::Unknown => cx.emit(CanvasEvent::Redraw(frame)),
        }
    }

    /// Where something asked for at `want` goes: the free place nearest
    /// it (`pm_storyboard::geometry::free_place`), clear of the frames'
    /// titles as the view shows them and of the images still being made.
    pub fn free_place(&self, want: Rect, cx: &App) -> Rect {
        let doc = self.board.read(cx).doc();
        let band = f64::from(theme::FRAME_TITLE_GAP + theme::FRAME_TITLE_SIZE * 1.25) / self.camera.zoom;
        let mut taken: Vec<_> = doc
            .elements()
            .iter()
            .filter(|e| e.is_frame())
            .map(|e| geometry::krect(&Rect::new(e.x, e.y - band, e.w, band)))
            .collect();
        taken.extend(self.ai.working.iter().filter_map(|w| w.place.as_ref()).map(geometry::krect));
        geometry::rect(model::free_place(doc, geometry::krect(&want), &taken))
    }

    /// An image Generate Image… made, on the board as the person's edit,
    /// one undo step (`ops` from [`generated_ops`]): selected and brought
    /// into view, unless the person is busy with the board, when what they
    /// have selected stays. Whether it landed.
    pub fn place_made(&mut self, ops: Vec<Op>, cx: &mut Context<Self>) -> bool {
        let made = ops.iter().find_map(|op| match op {
            Op::Add { element, .. } => Some((element.id, geometry::element_rect(element))),
            _ => None,
        });
        let busy = self.gesture.is_some() || self.editor.is_some() || self.composing.is_some();
        if busy {
            self.ai.landing = made.map(|(id, _)| id);
        }
        if self.apply(ops, None, cx).is_none() {
            self.ai.landing = None;
            return false;
        }
        if let (false, Some((id, r))) = (busy, made) {
            self.selected = vec![id];
            self.reveal(r, cx);
        }
        cx.notify();
        true
    }

    /// Generate Image…: the field for its prompt, above the bar, naming the
    /// image model that will make it; the AI's choice instead when the
    /// board's images can't be made now.
    pub(crate) fn begin_prompt(&mut self, cx: &mut Context<Self>) {
        let placeholder = match self.image_maker(cx) {
            Maker::Blocked(why) => return self.choose_images(why, cx),
            Maker::Ready(name) => format!("Describe an image for {name} to make"),
            Maker::Unknown => "Describe an image to make".to_owned(),
        };
        self.close_comment(cx);
        if let Some(field) = &self.ai.field {
            field.begin(&placeholder);
            self.ai.prompting = Some(self.now());
        }
        cx.notify();
    }

    /// Puts Generate Image…'s field away.
    pub(crate) fn close_prompt(&mut self, cx: &mut Context<Self>) {
        if self.ai.prompting.take().is_some() {
            if let Some(field) = &self.ai.field {
                field.end();
            }
            cx.notify();
        }
    }

    fn prompt_event(&mut self, code: isize, cx: &mut Context<Self>) {
        match code {
            CANCEL => self.close_prompt(cx),
            SUBMIT => {
                let prompt = self.ai.field.as_ref().map(|f| f.text().trim().to_owned()).unwrap_or_default();
                if prompt.is_empty() {
                    return;
                }
                let at = self.view_middle();
                self.close_prompt(cx);
                cx.emit(CanvasEvent::Generate { at, prompt });
            }
            _ => {}
        }
    }

    /// Generate Image…'s field, rising into place above the bar.
    pub(crate) fn prompt_element(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(opened) = self.ai.prompting else {
            if let Some(field) = &self.ai.field {
                field.hide();
            }
            return None;
        };
        let t = ((self.now() - opened) / FADE_SECONDS).clamp(0., 1.);
        if t < 1. {
            window.request_animation_frame();
        }
        let e = ease(t) as f32;
        let view = self.view_size().0;
        let width = PROMPT_WIDTH.min(view - 2. * chrome::EDGE).max(PROMPT_LEAST);
        let field = self.ai.field.as_mut()?;
        field.layout(width);
        let slot = field.element("storyboard-prompt-field", e);
        let w = px(width as f32);
        let left = ((self.bounds.size.width - w) / 2.).max(px(0.));
        let bottom = px(chrome::BAR_TOP + ABOVE - RISE * (1. - e));
        Some(div().absolute().left(left).bottom(bottom).w(w).h(px(FIELD as f32)).child(slot).into_any_element())
    }

    /// The notice above the bar (above the prompt's field while it is open).
    pub(crate) fn notice_element(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = self.now();
        let (text, since, leaving) = self.ai.notice.as_ref().map(|n| (n.text.clone(), n.since, n.leaving))?;
        let shown = ((now - since) / FADE_SECONDS).clamp(0., 1.);
        let left = leaving.map_or(1., |at| 1. - ((now - at) / FADE_SECONDS).clamp(0., 1.));
        if left <= 0. {
            self.ai.notice = None;
            return None;
        }
        if shown < 1. || left < 1. {
            window.request_animation_frame();
        }
        let alpha = (ease(shown) * left) as f32;
        let mut bottom = chrome::BAR_TOP + ABOVE;
        if self.ai.prompting.is_some() {
            bottom += FIELD as f32 + ABOVE;
        }
        let card = div()
            .id("storyboard-ai-notice")
            .occlude()
            .max_w(px(PROMPT_WIDTH as f32))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(CARD_RADIUS))
            .bg(theme::hex(CARD, 0.97))
            .border_1()
            .border_color(theme::white(0.08))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(theme::white(0.85))
            .opacity(alpha)
            .cursor_pointer()
            .child(text)
            .on_click(cx.listener(|c, _, _, cx| c.dismiss_notice(cx)));
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(bottom - RISE * (1. - alpha)))
                .flex()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    /// The AI's work over the board, after everything else on it: each
    /// frame being redrawn shimmers with a ring turning round its AI button;
    /// a new image's place shimmers with the ring and its prompt. The AI
    /// button under the pointer says what it does.
    pub(crate) fn paint_working(&mut self, scene: &Scene<'_>, painted: &Painted, window: &mut Window, cx: &mut App) {
        self.ai.buttons.clear();
        self.paint_redraw_hint(painted, window, cx);
        if self.ai.working.is_empty() {
            return;
        }
        window.request_animation_frame();
        let now = self.now();
        let view = scene.whole();
        let mut buttons = Vec::new();
        for w in &self.ai.working {
            let t = now - w.since;
            let lit = self.sparkle_hover == Some(w.id);
            match w.place {
                None => {
                    let Some(e) = scene.doc.element(w.id) else { continue };
                    let b = scene.bounds(&geometry::element_rect(e));
                    if !b.intersects(&view.dilate(px(DISC))) {
                        continue;
                    }
                    shimmer(b, px(scene.len(theme::FRAME_RADIUS)), t, window);
                    if let Some(at) = button_at(scene, e, painted, window) {
                        buttons.push((w.id, button(at, t, lit, window)));
                    }
                }
                Some(place) => {
                    let b = scene.bounds(&place);
                    if !b.intersects(&view.dilate(px(DISC))) {
                        continue;
                    }
                    let radius = px(scene.len(theme::FRAME_RADIUS));
                    window.paint_quad(
                        PaintQuad::new(b)
                            .corner_radii(radius)
                            .background(theme::white(theme::FRAME_FILL))
                            .border_widths(px(1.))
                            .border_color(theme::white(theme::FRAME_EDGE)),
                    );
                    shimmer(b, radius, t, window);
                    let c = b.center();
                    buttons.push((w.id, button(c, t, lit, window)));
                    let room = (b.size.width - px(24.)).max(px(0.));
                    let line = px(theme::CAPTION_SIZE * 1.4);
                    let top = c.y + px(DISC / 2. + 10.);
                    if top + line + px(8.) <= b.bottom() && room > px(40.) {
                        let text: SharedString = w.prompt.clone().into();
                        let shaped = window.text_system().shape_line(
                            text.clone(),
                            px(theme::CAPTION_SIZE),
                            &[paint::run(text.len(), theme::white(theme::FRAME_TITLE_ALPHA), FontWeight::NORMAL)],
                        );
                        let width = shaped.width.min(room);
                        let at = Bounds::new(point(c.x - width / 2., top), size(width, line));
                        paint::single_line(
                            &w.prompt,
                            at,
                            theme::CAPTION_SIZE,
                            FontWeight::NORMAL,
                            theme::white(theme::FRAME_TITLE_ALPHA),
                            window,
                            cx,
                        );
                    }
                }
            }
        }
        self.ai.buttons = buttons;
    }
}

impl Canvas {
    /// After the AI button under the pointer, what pressing it does: the
    /// redraw, naming the image model that will make it, or the choice.
    fn paint_redraw_hint(&self, painted: &Painted, window: &mut Window, cx: &mut App) {
        let Some(id) = self.sparkle_hover.filter(|id| !self.is_working(*id)) else { return };
        let Some((_, b)) = painted.sparkles.iter().find(|(e, _)| *e == id) else { return };
        let text = match self.image_maker(cx) {
            Maker::Ready(name) => format!("Redraw with {name}"),
            Maker::Unknown => "Redraw".to_owned(),
            Maker::Blocked(_) => "Choose how to make images".to_owned(),
        };
        let ink = theme::white(theme::FRAME_TITLE_ALPHA);
        let shared: SharedString = text.clone().into();
        let shaped = window
            .text_system()
            .shape_line(shared.clone(), px(theme::CAPTION_SIZE), &[paint::run(shared.len(), ink, FontWeight::NORMAL)]);
        let line = px(theme::CAPTION_SIZE * 1.4);
        let at = Bounds::new(point(b.right(), b.center().y - line / 2.), size(shaped.width, line));
        paint::single_line(&text, at, theme::CAPTION_SIZE, FontWeight::NORMAL, ink, window, cx);
    }
}

/// `text` as a sentence: with its full stop.
fn sentence(text: String) -> String {
    let text = text.trim_end().to_owned();
    if text.ends_with(['.', '!', '?', '…']) { text } else { format!("{text}.") }
}

/// Where frame `e`'s working button stands: its disc begins where the AI
/// button does, the same gap after the title (where the AI button was
/// painted, else where the frame's title row would place it).
fn button_at(scene: &Scene<'_>, e: &Element, painted: &Painted, window: &mut Window) -> Option<Point<Pixels>> {
    let wider = px((DISC - theme::SPARKLE) / 2.);
    if let Some((_, b)) = painted.sparkles.iter().find(|(id, _)| *id == e.id) {
        let c = b.center();
        return Some(point(c.x + wider, c.y));
    }
    let Kind::Frame(k) = &e.kind else { return None };
    let b = scene.bounds(&geometry::element_rect(e));
    if f32::from(b.size.width) < theme::FRAME_TITLE_FROM {
        return None;
    }
    let line = theme::FRAME_TITLE_SIZE * 1.25;
    let top = b.origin.y - px(theme::FRAME_TITLE_GAP + line);
    let title = if k.title.trim().is_empty() { "Frame" } else { k.title.as_str() };
    let text: SharedString = title.to_string().into();
    let shaped = window.text_system().shape_line(
        text.clone(),
        px(theme::FRAME_TITLE_SIZE),
        &[paint::run(text.len(), theme::white(1.), FontWeight::MEDIUM)],
    );
    let room = (f32::from(b.size.width) - theme::SPARKLE - theme::SPARKLE_GAP).max(0.);
    let width = f32::from(shaped.width).min(room);
    Some(point(
        b.origin.x + px(width + theme::SPARKLE_GAP + theme::SPARKLE / 2.) + wider,
        top + px(line / 2.),
    ))
}

/// A light crossing `b` (a frame, rounded by `radius`) from left to
/// right, `t` seconds in.
fn shimmer(b: Bounds<Pixels>, radius: Pixels, t: f64, window: &mut Window) {
    let phase = (t % (SWEEP_SECONDS + REST_SECONDS)) / SWEEP_SECONDS;
    if phase >= 1. {
        return;
    }
    let w = f32::from(b.size.width);
    let band = (w * BAND).max(BAND_LEAST);
    let x = b.origin.x + px(-band + ease(phase) as f32 * (w + band));
    let half = px(band / 2.);
    let mask = ContentMask { bounds: b, shape: b, corner_radii: Corners::all(radius), ..Default::default() };
    window.with_content_mask(Some(mask), |window| {
        let rise = Bounds::new(point(x, b.origin.y), size(half, b.size.height));
        let fall = Bounds::new(point(x + half, b.origin.y), size(half, b.size.height));
        let light = theme::white(BAND_ALPHA);
        let dark = theme::white(0.);
        window.paint_quad(PaintQuad::new(rise).background(linear_gradient(90., linear_color_stop(dark, 0.), linear_color_stop(light, 1.))));
        window.paint_quad(PaintQuad::new(fall).background(linear_gradient(90., linear_color_stop(light, 0.), linear_color_stop(dark, 1.))));
    });
}

/// The working button centred on `at`: the AI symbol (Stop under the
/// pointer) on a disc ringed by its track, with an arc turning round it.
/// Its bounds. Quads and the symbol only: a path would cost each frame
/// a render pass of its own for every button at work.
fn button(at: Point<Pixels>, t: f64, lit: bool, window: &mut Window) -> Bounds<Pixels> {
    let d = px(DISC);
    let b = Bounds::new(point(at.x - d / 2., at.y - d / 2.), size(d, d));
    window.paint_quad(
        PaintQuad::new(b)
            .corner_radii(d / 2.)
            .background(theme::hex(CARD, 1.))
            .border_widths(px(RING))
            .border_color(theme::white(TRACK_ALPHA)),
    );
    let r = DISC / 2. - RING / 2.;
    let start = (t / TURN_SECONDS).fract() as f32 * 360. - 90.;
    let dots = (ARC_DEGREES / DOT_DEGREES).ceil() as usize;
    let dot = px(RING);
    for k in 0..=dots {
        let a = (start + ARC_DEGREES * k as f32 / dots as f32).to_radians();
        let c = point(at.x + px(r * a.cos()), at.y + px(r * a.sin()));
        window.paint_quad(
            PaintQuad::new(Bounds::new(point(c.x - dot / 2., c.y - dot / 2.), size(dot, dot)))
                .corner_radii(dot / 2.)
                .background(theme::accent(1.)),
        );
    }
    let (name, s) = if lit { ("stop.fill", 8.) } else { ("sparkles", theme::SPARKLE) };
    if let Some(image) = pm_shell::symbol::rasterize(name, s, pm_shell::symbol::Weight::Medium, theme::ACCENT, window.scale_factor()) {
        let g = Bounds::new(point(at.x - px(s / 2.), at.y - px(s / 2.)), size(px(s), px(s)));
        let _ = window.paint_image(g, g, Corners::default(), 0., image, 0, false);
    }
    b
}

/// A copy of `doc` holding frame `frame` and what shows in it (none
/// of its earlier redraws, other frames or comments), to picture for a
/// redraw. None when `frame` isn't a frame on the board.
pub fn frame_copy(doc: &Document, frame: Id) -> Option<Document> {
    let f = doc.element(frame).filter(|e| e.is_frame())?;
    let area = geometry::element_rect(f);
    let redrew = |e: &Element| matches!(&e.kind, Kind::Image(i) if i.generated.as_ref().is_some_and(|g| g.from == Some(frame)));
    let kept: HashSet<Id> = doc
        .elements()
        .iter()
        .filter(|e| e.id == frame || (!e.is_frame() && !e.is_arrow() && !redrew(e) && (e.frame == Some(frame) || geometry::bounds(e).intersects(&area))))
        .map(|e| e.id)
        .collect();
    let joins = |end: &End| match end {
        End::Element { element, .. } => kept.contains(element),
        End::Point { x, y, .. } => area.contains(*x, *y),
    };
    let ops: Vec<Op> = doc
        .elements()
        .iter()
        .filter(|e| match &e.kind {
            Kind::Arrow(a) => joins(&a.from) && joins(&a.to),
            _ => kept.contains(&e.id),
        })
        .map(|e| {
            let mut e = e.clone();
            if e.frame != Some(frame) {
                e.frame = None;
            }
            Op::Add { element: e, index: None }
        })
        .collect();
    let mut copy = Document::new(doc.name.clone());
    copy.apply(&ops).ok()?;
    Some(copy)
}

/// What a redraw of `frame` asks the image model for: a finished still
/// keeping the frame's composition, with its title, its words and notes,
/// and where it stands in the story.
pub fn redraw_prompt(doc: &Document, frame: Id) -> Option<String> {
    let f = doc.element(frame).filter(|e| e.is_frame())?;
    let Kind::Frame(k) = &f.kind else { return None };
    let mut out = String::from(
        "Redraw this storyboard frame as a finished film still. Keep its composition: what is \
         where, the framing and the camera angle. Turn rough lines, shapes and placeholders \
         into real subjects, light and detail. Leave out the frame's border, its title and any \
         written words.",
    );
    let story = flow::flow(doc);
    let frames: Vec<&Element> = story.steps.iter().filter_map(|s| doc.element(s.id)).filter(|e| e.is_frame()).collect();
    let title = |e: &Element| match &e.kind {
        Kind::Frame(k) if !k.title.trim().is_empty() => Some(format!("“{}”", k.title.trim())),
        _ => None,
    };
    let at = frames.iter().position(|e| e.id == frame);
    out.push_str(&format!("\n\nStoryboard: “{}”", doc.name.trim()));
    if let Some(at) = at.filter(|_| frames.len() > 1) {
        out.push_str(&format!(", shot {} of {}", at + 1, frames.len()));
        let before = at.checked_sub(1).and_then(|i| frames.get(i)).and_then(|e| title(e));
        let after = frames.get(at + 1).and_then(|e| title(e));
        match (before, after) {
            (Some(b), Some(a)) => out.push_str(&format!(" (after {b}, before {a})")),
            (Some(b), None) => out.push_str(&format!(" (after {b})")),
            (None, Some(a)) => out.push_str(&format!(" (before {a})")),
            (None, None) => {}
        }
    }
    out.push('.');
    if !k.title.trim().is_empty() {
        out.push_str(&format!("\nFrame: “{}”", k.title.trim()));
    }
    let contents: Vec<Id> = story.steps.iter().find(|s| s.id == frame).map(|s| s.contents.clone()).unwrap_or_default();
    let (mut words, mut notes) = (Vec::new(), Vec::new());
    for e in contents.iter().filter_map(|id| doc.element(*id)) {
        match &e.kind {
            Kind::Note(n) if !n.text.trim().is_empty() => notes.push(n.text.trim().to_owned()),
            Kind::Text(t) if !t.text.trim().is_empty() => words.push(t.text.trim().to_owned()),
            Kind::Shape(s) => words.extend(s.text.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)),
            _ => {}
        }
    }
    let mut room = WORDS;
    for (label, list) in [("Words in the frame", words), ("Notes", notes)] {
        let joined = clipped(&list.join(" · "), room);
        if !joined.is_empty() {
            room = room.saturating_sub(joined.chars().count());
            out.push_str(&format!("\n{label}: {joined}"));
        }
    }
    Some(out)
}

/// `text`, at most `most` characters, cut at a word with an ellipsis.
fn clipped(text: &str, most: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= most {
        return text;
    }
    let cut: String = text.chars().take(most.saturating_sub(1)).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head).trim_end().to_owned();
    if cut.is_empty() { String::new() } else { format!("{cut}…") }
}

/// The redraw of `frame` on the board: image `id` (the picture at
/// `media`) over the whole frame, in it and in front of everything.
pub fn redraw_ops(frame: &Element, id: Id, media: Media, generated: Generated) -> Vec<Op> {
    let kind = Kind::Image(pm_storyboard::Image { media, generated: Some(generated) });
    vec![
        Op::Add { element: Element::new(id, frame.x, frame.y, frame.w, frame.h, kind), index: None },
        Op::Frame { ids: vec![id], frame: Some(frame.id) },
    ]
}

/// A made image on the board: image `id` (the picture at `media`)
/// in `place`, in front of everything.
pub fn generated_ops(place: &Rect, id: Id, media: Media, generated: Generated) -> Vec<Op> {
    let kind = Kind::Image(pm_storyboard::Image { media, generated: Some(generated) });
    vec![Op::Add { element: Element::new(id, place.x, place.y, place.w, place.h, kind), index: None }]
}

/// The place Generate Image… asks for, for an image `aspect` (width by
/// height) centred on `at`: [`LONG`] on its long side. It lands in the free
/// place nearest this (`Canvas::free_place`).
pub fn landing(at: P, aspect: (f64, f64)) -> Rect {
    let (aw, ah) = if aspect.0 > 0. && aspect.1 > 0. { aspect } else { (1., 1.) };
    let (w, h) = if aw >= ah { (LONG, (LONG * ah / aw).round()) } else { ((LONG * aw / ah).round(), LONG) };
    Rect::new(at.0 - w / 2., at.1 - h / 2., w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use pm_storyboard::{Arrow, ArrowStyle, Frame, Note, Provider, Sketch, Text};

    fn add(doc: &mut Document, e: Element) -> Id {
        let id = e.id;
        doc.apply(&[Op::Add { element: e, index: None }]).unwrap();
        id
    }

    fn frame(doc: &mut Document, title: &str, x: f64) -> Id {
        let id = doc.fresh_id();
        add(doc, Element::new(id, x, 0., 1600., 900., Kind::Frame(Frame { title: title.into(), ..Default::default() })))
    }

    fn inside(doc: &mut Document, frame: Id, kind: Kind, x: f64) -> Id {
        let id = doc.fresh_id();
        let mut e = Element::new(id, x, 100., 300., 200., kind);
        e.frame = Some(frame);
        add(doc, e)
    }

    fn made(from: Option<Id>) -> Generated {
        Generated { prompt: "a kite".into(), model: "gpt-image-2.6-sunburst".into(), provider: Provider::Aero, from, at: "2026-12-16T12:00:00Z".into(), extra: Default::default() }
    }

    fn board() -> (Document, Id, Id, Id) {
        let mut doc = Document::new("Ent");
        let opening = frame(&mut doc, "Opening", 0.);
        let ride = frame(&mut doc, "The ride", 2000.);
        let ending = frame(&mut doc, "Ending", 4000.);
        let a = inside(&mut doc, opening, Kind::Note(Note { text: "Skyline at dusk".into(), ..Default::default() }), 100.);
        let b = inside(&mut doc, ride, Kind::Note(Note { text: "Hold two beats, then cut on the downbeat.".into(), ..Default::default() }), 2100.);
        inside(&mut doc, ride, Kind::Text(Text { text: "CLOSE ON THE RIDER".into(), ..Default::default() }), 2500.);
        inside(&mut doc, ride, Kind::Sketch(Sketch::default()), 2900.);
        let c = inside(&mut doc, ending, Kind::Note(Note { text: "Fade out".into(), ..Default::default() }), 4100.);
        for (from, to) in [(a, b), (b, c)] {
            let id = doc.fresh_id();
            let k = Kind::Arrow(Arrow { from: End::element(from), to: End::element(to), style: ArrowStyle::Curved, label: None, color: None });
            add(&mut doc, Element::new(id, 0., 0., 0., 0., k));
        }
        (doc, opening, ride, ending)
    }

    #[test]
    fn a_redraw_pictures_the_frame_alone_without_its_earlier_redraws() {
        let (mut doc, _, ride, _) = board();
        let earlier = doc.fresh_id();
        let f = doc.element(ride).unwrap().clone();
        doc.apply(&redraw_ops(&f, earlier, Media::new("/tmp/earlier.png"), made(Some(ride)))).unwrap();
        let loose = doc.fresh_id();
        add(&mut doc, Element::new(loose, 2050., 700., 100., 100., Kind::Note(Note::default())));
        let away = doc.fresh_id();
        add(&mut doc, Element::new(away, 9000., 0., 100., 100., Kind::Note(Note::default())));
        let copy = frame_copy(&doc, ride).unwrap();
        let ids: Vec<Id> = copy.elements().iter().map(|e| e.id).collect();
        assert_eq!(ids[0], ride, "the frame is under what is in it");
        assert_eq!(copy.elements().len(), 5, "the frame, its note, text and sketch, and the note over it: {ids:?}");
        assert!(ids.contains(&loose));
        assert!(!ids.contains(&earlier) && !ids.contains(&away));
        assert!(copy.elements().iter().all(|e| !e.is_arrow()), "arrows leading out of the frame stay out");
        assert!(copy.comments().is_empty());
        assert_eq!(frame_copy(&doc, loose), None, "only a frame is redrawn");
    }

    #[test]
    fn a_redraw_asks_for_a_still_with_the_frames_words_and_place_in_the_story() {
        let (doc, opening, ride, _) = board();
        let prompt = redraw_prompt(&doc, ride).unwrap();
        assert!(prompt.starts_with("Redraw this storyboard frame as a finished film still."), "{prompt}");
        assert!(!prompt.contains("  "), "one space between words: {prompt}");
        assert!(prompt.contains("Storyboard: “Ent”, shot 2 of 3 (after “Opening”, before “Ending”)."), "{prompt}");
        assert!(prompt.contains("\nFrame: “The ride”"), "{prompt}");
        assert!(prompt.contains("\nWords in the frame: CLOSE ON THE RIDER"), "{prompt}");
        assert!(prompt.contains("\nNotes: Hold two beats, then cut on the downbeat."), "{prompt}");
        assert!(!prompt.contains("Skyline"), "another frame's note stays out: {prompt}");
        let first = redraw_prompt(&doc, opening).unwrap();
        assert!(first.contains("shot 1 of 3 (before “The ride”)."), "{first}");
        assert_eq!(clipped("one two three", 9), "one two…");
        assert_eq!(clipped("one two", 9), "one two");
    }

    #[test]
    fn a_redraw_lands_over_its_frame_in_it_and_in_front_as_one_edit() {
        let (mut doc, _, ride, _) = board();
        let f = doc.element(ride).unwrap().clone();
        let id = doc.fresh_id();
        let mut media = Media::new("/b/Ent Media/Generated x.png");
        media.width = Some(1536);
        media.height = Some(864);
        let change = doc.apply(&redraw_ops(&f, id, media, made(Some(ride)))).unwrap();
        assert_eq!(change.created, vec![id]);
        let e = doc.elements().last().unwrap();
        assert_eq!(e.id, id, "in front");
        assert_eq!((e.x, e.y, e.w, e.h, e.frame), (f.x, f.y, f.w, f.h, Some(ride)));
        let Kind::Image(image) = &e.kind else { panic!() };
        assert_eq!(image.media.width, Some(1536));
        let g = image.generated.as_ref().unwrap();
        assert_eq!((g.from, g.model.as_str(), g.provider), (Some(ride), "gpt-image-2.6-sunburst", Provider::Aero));
    }

    #[test]
    fn a_made_image_lands_centred_where_it_was_asked_for() {
        let r = landing((100., 50.), (16., 9.));
        assert_eq!((r.x, r.y, r.w, r.h), (-140., -85., 480., 270.));
        let tall = landing((0., 0.), (9., 16.));
        assert_eq!((tall.w, tall.h), (270., 480.));
        assert_eq!(landing((0., 0.), (0., 0.)).w, 480.);
        let mut doc = Document::new("t");
        let id = doc.fresh_id();
        doc.apply(&generated_ops(&r, id, Media::new("/b/x.png"), made(None))).unwrap();
        let e = doc.element(id).unwrap();
        assert_eq!((e.x, e.w, e.frame), (-140., 480., None));
    }
}
