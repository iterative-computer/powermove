//! Onboarding's pages: one dark window holding the editor. "This is
//! Powermove" shows it; the Agent's prompt box arrives alone on a ring of
//! dots, then the two stand together. A sent request's words break into dots
//! and the dots become the editor being built (`dots`), while the rest of
//! setup goes on beside it. Every way forward and back is the system's glass.
use super::*;
use crate::{
    text::{TextEvent, TextField, TextKind},
    welcome::{Build, Choice, Composer, MenuRow, Page, Scene},
};
use pm_wave::bezier_ease;
use std::sync::Arc;

#[path = "dots.rs"]
pub mod dots;

/// The introduction: the title leaves and the prompt box arrives alone, its
/// rings start, and the editor joins it.
const SOLO_AT: f64 = 3.05;
const BOX_AT: f64 = SOLO_AT + 0.38;
/// The rings are all but gone before the box moves.
const TOGETHER_AT: f64 = BOX_AT + 3.1;
const TOGETHER_REDUCED: f64 = BOX_AT + 0.7;
/// The editor's way from one place to the next, and a page's.
const MOVE_SECONDS: f64 = 0.6;
/// A page's words fade out where they stand; the next ones fade in once they
/// are gone, rising a little. The way on and Back don't move.
const PAGE_SECONDS: f64 = 0.42;
const LEAVE_PAGE_SECONDS: f64 = 0.13;
const ENTER_AT: f64 = 0.1;
const RISE: f32 = 8.;
const CURVE: [f64; 4] = [0.32, 0.72, 0., 1.];
/// The words lift out of the box, break into dots, and the page under the
/// editor they make follows.
const LIFT_SECONDS: f64 = 0.5;
const TURN: f32 = 0.8;
const MADE_SECONDS: f64 = TURN as f64 + 1.3;
/// Send to the building page standing still.
pub const SENT_SECONDS: f64 = MADE_SECONDS + PAGE_SECONDS;
const WORDS_SIZE: f32 = 28.;
const WORDS_LINE: f32 = 1.334;
const WORDS_ROOM: f32 = 430.;
/// The prompt box: the Agent panel's, a quarter larger.
const BOX_WIDTH: f32 = 480.;
const BOX_TEXT: f32 = 15.;
const BOX_RADIUS: f32 = 10.;
const BOX_LINES: f32 = 3.;
const BOX_PAD: f32 = 8.;
const BOX_ROW: f32 = 30.;
const BOX_FOOT: f32 = 10.;
/// The prompt box's top on the first page, and how far up it stands alone.
const ASK_TOP: f32 = 454.;
const ALONE: f32 = 146.;
const YOURS_TOP: f32 = 460.;
/// The other pages' column, its cards' corner and a row's icon.
const COLUMN: f32 = 440.;
/// The email field: as wide and high as Continue with Google under it.
pub(super) const FIELD: (f32, f32) = (COLUMN, 50.);
const CARD_RADIUS: f32 = 22.;
const ROW: f32 = 62.;
const ICON: f32 = 36.;
const MODEL_ROW: f32 = 50.;
const MODELS_HEIGHT: f32 = 179.;
/// The buttons: a page's one action, a pair's, and a quiet one's height.
const MAIN: (f32, f32) = (320., 46.);
const PAIR: (f32, f32) = (235., 40.);
const QUIET_HEIGHT: f32 = 32.;
/// Every page's way on stands as far from the window's foot as its title from
/// the top; a quieter way past it goes under.
const HEAD: f32 = 66.;
const MAIN_FOOT: f32 = 66.;
const BACK: f32 = 36.;
/// How long an idea stands in an empty prompt box.
const IDEA_SECONDS: f64 = 3.4;

/// Where the editor stands: its corner, its scale, and how much of it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    x: f32,
    y: f32,
    scale: f32,
    seen: f32,
}
const fn spot(x: f32, y: f32, scale: f32, seen: f32) -> Spot {
    Spot { x, y, scale, seen }
}
const OPEN: Spot = spot(82., 96., 0.4149, 1.);
const ASIDE: Spot = spot(233., 56., 0.245, 0.);
const CARD: Spot = spot(215., 38., 0.265, 1.);
const MAKING: Spot = spot(82., 62., 0.4149, 1.);
/// Over the building page's words, evenly between the window's top and them.
const BUILT: Spot = spot(215., 52., 0.265, 1.);
/// The last page's editor: between its words (`line`: the title has a line
/// under it) and its button.
fn end(line: bool) -> Spot {
    let (w, h) = window_size();
    let (top, bottom) = (HEAD + if line { 83. } else { 60. }, h - MAIN_FOOT - MAIN.1 - 32.);
    let scale = (bottom - top) / dots::EDITOR.1;
    spot((w - dots::EDITOR.0 * scale) / 2., top, scale, 1.)
}
/// The pages whose one way on stands at the window's foot.
fn has_main(page: Page) -> bool {
    matches!(page, Page::Building | Page::Account | Page::Speech | Page::Done)
}
fn main_button(frame: &Frame) -> Option<&welcome::Button> {
    frame.buttons.iter().find(|b| matches!(b.id.as_str(), "continue" | "offer:get"))
}

/// Which part of the introduction shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Editor,
    Box,
    Together,
}

/// An editor in dots: the words it came from, and the layouts it tries.
struct Making {
    /// When the words were sent.
    at: f64,
    /// The words' lines: the text, its left and top at `WORDS_SIZE`.
    lines: Vec<(String, f32, f32)>,
    size: f32,
    /// Where the first line stood in the prompt box.
    from: (f32, f32),
    /// The renderer has its dots and layouts.
    ready: bool,
    layout: usize,
    changing: Option<f64>,
    rested: f64,
    leaving: Option<f64>,
}

#[derive(Default)]
pub(super) struct State {
    /// The first frame drawn live (not carried by the stage's wave).
    started: Option<f64>,
    /// The introduction has played, or was passed.
    introduced: bool,
    page: Option<Page>,
    page_at: f64,
    /// The page as last drawn, and the one on its way out.
    drawn: Option<Frame>,
    leaving: Option<(Frame, f64)>,
    shot: Option<(Spot, Spot, f64)>,
    /// No editor on this page.
    hidden: bool,
    /// The page before had the way on, and Back: they stay as they are.
    kept_main: bool,
    kept_back: bool,
    /// How far the page being drawn is faded, for what AppKit draws on it.
    pub(super) veil: f32,
    ring_at: Option<f64>,
    sent: u64,
    making: Option<Making>,
    dots: dots::State,
    texture: Option<Arc<NativeTexture>>,
    field: Option<(Entity<TextField>, u64)>,
    field_height: f32,
    menu: Option<&'static str>,
    /// The menu a press outside just closed, and when: the same press on its
    /// own button doesn't open it again.
    closed: Option<(&'static str, f64)>,
    asked: u64,
    had_agent: bool,
    idea: usize,
    ideas_running: bool,
    pub(super) controls: std::collections::HashMap<String, Entity<NativeControl>>,
    /// The app's window as last drawn here: the next picture frees it.
    live: Option<Arc<RenderImage>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Glass {
    /// The page's one way on, in the accent.
    Main(f32, f32),
    /// Another way, as wide as given.
    Other(f32, f32),
    /// Back: a circle holding a chevron.
    Back,
}

/// The buttons made once for every page, by their key.
fn stands(look: Glass) -> Option<&'static str> {
    match look {
        Glass::Back => Some("back"),
        look if look == Glass::Main(MAIN.0, MAIN.1) => Some("main"),
        _ => None,
    }
}
fn mix(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}
fn smooth(x: f64) -> f32 {
    let x = x.clamp(0., 1.) as f32;
    x * x * (3. - 2. * x)
}
fn curve(x: f64) -> f32 {
    bezier_ease(CURVE, x.clamp(0., 1.)) as f32
}
fn window_size() -> (f32, f32) {
    let m = &crate::scale().metrics;
    (m.welcome_width, m.welcome_height)
}
fn text_width(text: &str, size: f32, weight: FontWeight, window: &mut Window) -> f32 {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: Font {
            family: pm_design::TEXT_FONT.into(),
            weight,
            ..style.font()
        },
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(text.to_owned().into(), px(size), &[run])
            .width,
    )
}
/// `text` in lines no wider than `room` at `size`, broken between words (a
/// word wider than a line stands alone on its own).
fn wrap(text: &str, size: f32, room: f32, window: &mut Window) -> Vec<String> {
    let mut lines = vec![];
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let longer = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if !line.is_empty() && text_width(&longer, size, FontWeight::NORMAL, window) > room {
                lines.push(std::mem::replace(&mut line, word.to_owned()));
            } else {
                line = longer;
            }
        }
        lines.push(line);
    }
    lines
}

impl WelcomeView {
    fn scene_motion(&self) -> bool {
        !self.tokens.accessibility.reduce_motion
    }
    /// Which part of the introduction shows at `now`.
    fn part(&self, scene: &Scene, now: f64) -> Part {
        let st = &self.scene;
        if scene.page != Page::Ask || !scene.intro || st.introduced {
            return Part::Together;
        }
        let age = st.started.map_or(0., |at| now - at);
        let together = if self.scene_motion() { TOGETHER_AT } else { TOGETHER_REDUCED };
        if age < SOLO_AT {
            Part::Editor
        } else if age < together || st.menu.is_some() {
            Part::Box
        } else {
            Part::Together
        }
    }
    /// The prompt box's top on `page`.
    fn box_top(&self, page: Page, part: Part) -> f32 {
        match (page, part) {
            (Page::Yours, _) => YOURS_TOP,
            (_, Part::Together) => ASK_TOP,
            _ => ASK_TOP - ALONE,
        }
    }
    /// The prompt box's top as it rides down to the editor, and how far it is.
    fn ride(&mut self, page: Page, part: Part, window: &mut Window) -> (f32, f32) {
        let joined = self.shown(SCENE_KEY + 2, part == Part::Together, Preset::Show, window);
        let (from, to) = (self.box_top(page, Part::Box), self.box_top(page, Part::Together));
        (mix(from, to, joined), joined)
    }
    /// The editor's place now, on its way.
    fn shot_now(&self, now: f64) -> Spot {
        let Some((from, to, at)) = self.scene.shot else { return OPEN };
        let p = curve((now - at) / MOVE_SECONDS);
        // It leaves with its page's words, and comes in with the next one's.
        let seen = match (self.scene.hidden, from.seen <= 0.) {
            (true, _) => smooth((now - at) / LEAVE_PAGE_SECONDS),
            (_, true) if self.scene.introduced => smooth((now - at - ENTER_AT) / 0.3),
            _ => smooth((now - at) / 0.45),
        };
        spot(
            mix(from.x, to.x, p),
            mix(from.y, to.y, p),
            mix(from.scale, to.scale, p),
            mix(from.seen, to.seen, seen),
        )
    }
    fn send_shot(&mut self, to: Option<Spot>, now: f64) {
        let hidden = std::mem::replace(&mut self.scene.hidden, to.is_none());
        let still = |at: Spot| Some((at, at, now - MOVE_SECONDS));
        self.scene.shot = match (self.scene.shot, to) {
            (Some(_), None) if hidden => return,
            (Some((_, at, _)), Some(to)) if !hidden && at == to => return,
            (None, to) => still(to.unwrap_or(Spot { seen: 0., ..CARD })),
            // It fades where it is, and comes back where it is wanted: it
            // never crosses the window between two pages.
            (Some(_), None) => {
                self.scene.hidden = false;
                let here = self.shot_now(now);
                self.scene.hidden = true;
                let gone = Spot { seen: 0., ..here };
                if self.scene_motion() { Some((here, gone, now)) } else { still(gone) }
            }
            (Some(_), Some(to)) if !self.scene_motion() => still(to),
            (Some(_), Some(to)) if hidden => {
                let scale = to.scale * 0.98;
                let inset = |size: f32| size * (to.scale - scale) / 2.;
                let from = spot(to.x + inset(dots::EDITOR.0), to.y + inset(dots::EDITOR.1), scale, 0.);
                Some((from, to, now))
            }
            (Some(_), Some(to)) => Some((self.shot_now(now), to, now)),
        };
    }

    /// One frame of onboarding's window.
    pub(super) fn scene_window(
        &mut self,
        scene: &Scene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.motion.frame(window);
        let frame = self.frame.clone();
        let t = self.tokens.clone();
        let c = &t.colors;
        let now = self.now();
        let motion = self.scene_motion();
        let live = self.snapshot.is_none();
        let mut moving = false;
        self.scene.dots.warm(window);
        if live && self.scene.started.is_none() {
            self.scene.started = Some(now);
        }
        // A new page: the one before leaves as it arrives.
        if self.scene.page != Some(scene.page) {
            if let Some(before) = self.scene.page {
                self.scene.leaving = self.scene.drawn.take().map(|f| (f, now));
                self.scene.kept_main = has_main(before);
                self.scene.kept_back = self.scene.leaving.as_ref().is_some_and(|(f, _)| f.back.is_some());
                self.scene.page_at = now;
                self.scene.introduced = true;
            } else {
                self.scene.page_at = now - PAGE_SECONDS;
                self.scene.introduced = !scene.intro;
            }
            self.scene.page = Some(scene.page);
            self.scene.menu = None;
            self.scene.field = None;
            if scene.page != Page::Account {
                self.sign_in_stage = None;
            }
        }
        let part = self.part(scene, now);
        if scene.intro && !self.scene.introduced {
            // Every frame until the two stand together.
            moving = live;
            if part == Part::Together {
                self.scene.introduced = true;
            }
        }
        self.track_making(scene, part, now, window);
        let formed = self
            .scene
            .making
            .as_ref()
            .is_none_or(|m| now - m.at > MADE_SECONDS);
        self.send_shot(
            match scene.page {
                Page::Ask => Some(match part {
                    Part::Editor => OPEN,
                    Part::Box => ASIDE,
                    Part::Together => CARD,
                }),
                Page::Building if !formed => Some(MAKING),
                Page::Building => Some(BUILT),
                Page::Yours => Some(CARD),
                Page::Account | Page::Speech => None,
                Page::Done => Some(end(!frame.line.is_empty())),
            },
            now,
        );
        let shot = self.shot_now(now);
        if let Some((_, _, at)) = self.scene.shot {
            moving |= now - at < MOVE_SECONDS;
        }

        let mut root = div()
            .id("welcome")
            .role(Role::Group)
            .accessibility_id("shell.welcome")
            .aria_label(frame.title.clone())
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family(pm_design::TEXT_FONT)
            .text_color(rgb(c.text))
            .bg(rgb(crate::scale().colors.welcome_ground))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key));

        // "This is Powermove", over the editor, once.
        if part == Part::Editor {
            let age = self.scene.started.map_or(0., |at| now - at);
            let p = if live { smooth((age - 0.05) / 0.45) } else { 0. };
            let out = smooth((age - (SOLO_AT - 0.3)) / 0.3);
            root = root.child(
                div()
                    .id("welcome-title")
                    .debug_selector(|| "welcome-title".into())
                    .role(Role::Heading)
                    .aria_label("This is Powermove")
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(28. + if motion { 12. * (1. - p) } else { 0. }))
                    .h(px(52.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(p * (1. - out))
                    .map(heading)
                    .child("This is Powermove"),
            );
        }
        // A new picture comes a few times a second, and the window keeps
        // each one until it is told.
        let live_now = scene.live.as_ref().map(|l| l.0.clone());
        let live_before = std::mem::replace(&mut self.scene.live, live_now.clone());
        if let Some(old) = live_before
            && live_now.is_none_or(|new| !Arc::ptr_eq(&old, &new))
        {
            window.drop_image(old).ok();
        }
        root = root.children(self.editor(scene, shot, now));

        // The page leaving, then the one here.
        let mut standing: [Option<(welcome::Button, f32)>; 2] = [None, None];
        let back = |frame: &Frame| frame.back.as_ref().map(|label| welcome::Button::new("back", label));
        if let Some((before, at)) = self.scene.leaving.clone() {
            let u = (now - at) / LEAVE_PAGE_SECONDS;
            if u >= 1. {
                self.scene.leaving = None;
            } else {
                moving = true;
                let left = 1. - smooth(u);
                let old = before.scene.clone().unwrap_or_default();
                standing = [
                    main_button(&before).filter(|_| has_main(old.page)).map(|b| (b.clone(), left)),
                    back(&before).map(|b| (b, left)),
                ];
                self.scene.veil = 1. - left;
                self.fade_controls(old.page, left, cx);
                let page = self.page(&before, &old, Part::Together, false, window, cx);
                root = root.child(
                    // The page leaving, the page here and the buttons that
                    // stay each have an id of their own: they hold titles and
                    // buttons of the same names, and accessibility takes each
                    // id once.
                    div()
                        .id("welcome-leaving")
                        .absolute()
                        .inset_0()
                        .opacity(left)
                        .child(page),
                );
            }
        }
        // The building page waits until the words have become the editor.
        let waits = scene.page == Page::Building && !formed;
        if waits {
            self.scene.page_at = now;
            self.scene.kept_main = false;
            moving = true;
        } else if live || scene.page != Page::Ask {
            let age = now - self.scene.page_at;
            moving |= age < PAGE_SECONDS;
            let p = curve((age - ENTER_AT) / (PAGE_SECONDS - ENTER_AT));
            let dy = if motion && scene.page != Page::Ask { RISE * (1. - p) } else { 0. };
            let alpha = smooth((age - ENTER_AT) / 0.22);
            let seen = |kept: bool| if kept { 1. } else { alpha };
            if has_main(scene.page) {
                standing[0] = main_button(&frame).map(|b| (b.clone(), seen(self.scene.kept_main)));
            }
            if let Some(button) = back(&frame) {
                standing[1] = Some((button, seen(self.scene.kept_back)));
            }
            self.scene.veil = 1. - alpha;
            self.fade_controls(scene.page, alpha, cx);
            let page = self.page(&frame, scene, part, true, window, cx);
            root = root.child(
                div()
                    .id("welcome-here")
                    .absolute()
                    .inset_0()
                    .top(px(dy))
                    .opacity(alpha)
                    .child(page),
            );
        }
        let [main, back] = standing;
        if let Some((button, seen)) = main {
            let control = self.standing(scene.page, &button, Glass::Main(MAIN.0, MAIN.1), seen, window, cx);
            root = root.child(
                div()
                    .id("welcome-main")
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(MAIN_FOOT))
                    .flex()
                    .justify_center()
                    .child(control),
            );
        }
        if let Some((button, seen)) = back.filter(|_| live) {
            let control = self.standing(scene.page, &button, Glass::Back, seen, window, cx);
            root = root.child(div().id("welcome-back-place").absolute().left(px(18.)).top(px(46.)).child(control));
        }
        root = root.children(self.pill_over(scene, window, cx));
        let (words, flying) = self.words(now, motion);
        root = root.children(words);
        moving |= flying;
        let (dots, drawing) = self.dots_over(scene, shot, part, now, window);
        root = root.children(dots);
        moving |= drawing;
        self.scene.drawn = Some(frame);
        if moving && self.clock.is_none() {
            window.request_animation_frame();
        }
        root
    }

    /// Starts, holds and ends the editor in dots as the flow says.
    fn track_making(&mut self, scene: &Scene, part: Part, now: f64, window: &mut Window) {
        let working = scene.build == Build::Working;
        if working && (scene.sent != self.scene.sent || self.scene.making.is_none()) {
            // The request's words fly from the box they were typed in; a
            // build already under way (this window opened on it) just shows.
            let from_box = scene.sent != self.scene.sent && self.scene.started.is_some() && self.scene_motion();
            let page = self
                .scene
                .leaving
                .as_ref()
                .and_then(|(f, _)| f.scene.as_ref())
                .map_or(Page::Ask, |s| s.page);
            let (w, h) = window_size();
            let mut size = WORDS_SIZE;
            let mut lines = vec![];
            if from_box {
                let wrapped = wrap(&scene.request, BOX_TEXT, BOX_WIDTH - 30., window);
                size = size.min(WORDS_ROOM / (wrapped.len().max(1) as f32 * WORDS_LINE)).max(13.);
                let shown = ((WORDS_ROOM / (size * WORDS_LINE)) as usize).max(1);
                let height = wrapped.len().min(shown) as f32 * size * WORDS_LINE;
                let widths: Vec<f32> = wrapped
                    .iter()
                    .take(shown)
                    .map(|l| text_width(l, size, FontWeight::NORMAL, window))
                    .collect();
                let left = (w - widths.iter().copied().fold(0., f32::max)) / 2.;
                lines = wrapped
                    .into_iter()
                    .take(shown)
                    .enumerate()
                    .map(|(i, l)| (l, left, (h - height) / 2. + i as f32 * size * WORDS_LINE))
                    .collect();
            }
            self.scene.making = Some(Making {
                at: if from_box { now } else { now - MADE_SECONDS - 1. },
                size,
                from: ((w - BOX_WIDTH) / 2. + 16., self.box_top(page, part) + 16.),
                lines,
                ready: false,
                layout: 0,
                changing: None,
                rested: now,
                leaving: None,
            });
        }
        self.scene.sent = scene.sent;
        // Built (or given up): the dots leave where the editor is in sight.
        let seen = !matches!(scene.page, Page::Account | Page::Speech);
        let settled = now - self.scene.page_at > 0.5 || matches!(scene.page, Page::Ask);
        if let Some(making) = &mut self.scene.making
            && !working
        {
            match making.leaving {
                Some(at) if now - at > dots::LEAVE_SECONDS => self.scene.making = None,
                Some(_) => {}
                None if seen && settled => making.leaving = Some(now),
                None => {}
            }
        }
    }

    /// The editor's picture at `shot`: the app's own window once it has the
    /// interface asked for, before that Powermove as it opens.
    fn editor(&self, scene: &Scene, shot: Spot, now: f64) -> Option<AnyElement> {
        if shot.seen <= 0.002 {
            return None;
        }
        let (w, h) = (dots::EDITOR.0 * shot.scale, dots::EDITOR.1 * shot.scale);
        let making = self.scene.making.as_ref();
        let picture_in = match making {
            None => 1.,
            Some(m) => match m.leaving {
                Some(at) => smooth((now - at - 0.25) / 1.),
                None if m.lines.is_empty() => 0.,
                None => 1. - smooth((now - m.at) / 0.45),
            },
        };
        let live = scene.live.as_ref().filter(|_| scene.build == Build::Ready);
        let image = match live {
            Some(live) => Some(live.0.clone()),
            None => picture("editor").map(|(image, _)| image),
        };
        let radius = 16. * shot.scale / 0.4149 * 0.6;
        Some(
            div()
                .id("welcome-editor")
                .debug_selector(|| "welcome-editor".into())
                .role(Role::Image)
                .aria_label(match scene.build {
                    Build::Working => "Your new editor, being built",
                    Build::Ready => "Your new editor",
                    _ => "The Powermove editor",
                })
                .absolute()
                .left(px(shot.x))
                .top(px(shot.y))
                .w(px(w))
                .h(px(h))
                .opacity(shot.seen)
                .rounded(px(radius))
                .overflow_hidden()
                .bg(rgba(alpha(0x070707, picture_in)))
                .when(picture_in > 0.002, |d| {
                    d.children(image.map(|image| {
                        img(ImageSource::Render(image))
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .opacity(picture_in)
                    }))
                })
                .into_any_element(),
        )
    }

    /// The request's words on their way out of the prompt box.
    fn words(&self, now: f64, motion: bool) -> (Vec<AnyElement>, bool) {
        let Some(m) = self.scene.making.as_ref().filter(|m| motion && !m.lines.is_empty()) else {
            return (vec![], false);
        };
        let t = now - m.at;
        let out = smooth((t - f64::from(TURN) + 0.28) / 0.26);
        if out >= 1. {
            return (vec![], false);
        }
        let p = curve(t / LIFT_SECONDS);
        let size = mix(BOX_TEXT, m.size, p);
        let words = m
            .lines
            .iter()
            .enumerate()
            .map(|(i, (line, left, top))| {
                let y = m.from.1 + i as f32 * BOX_TEXT * 1.5;
                div()
                    .absolute()
                    .left(px(mix(m.from.0, *left, p)))
                    .top(px(mix(y, *top, p)))
                    .text_size(px(size))
                    .line_height(px(size * mix(1.5, WORDS_LINE, p)))
                    .whitespace_nowrap()
                    .text_color(rgb(self.tokens.colors.text))
                    .opacity(1. - out)
                    .child(line.clone())
                    .into_any_element()
            })
            .collect();
        (words, true)
    }

    /// Every dot over the window: the prompt box's rings and the editor being
    /// built. Answers whether another frame is due.
    fn dots_over(
        &mut self,
        scene: &Scene,
        shot: Spot,
        part: Part,
        now: f64,
        window: &mut Window,
    ) -> (Option<AnyElement>, bool) {
        let motion = self.scene_motion();
        let accent = self.tokens.colors.accent;
        let (w, h) = window_size();
        let waiting = self.scene.dots.renderer.is_none() && !self.scene.dots.failed();
        // The rings, once, as the box arrives alone.
        let age = self.scene.started.map_or(0., |at| now - at);
        if part == Part::Box && self.scene.ring_at.is_none() && age >= BOX_AT {
            self.scene.ring_at = Some(now);
        }
        let ring = self
            .scene
            .ring_at
            .map(|at| now - at)
            .filter(|t| *t < dots::RING_SECONDS && (scene.page == Page::Ask || *t < 0.6));
        // Round the box where it is, not where it is going.
        let top = match ring {
            Some(_) => self.ride(Page::Ask, part, window).0,
            None => self.box_top(Page::Ask, part),
        };
        let half = self.box_height() / 2.;
        let st = &mut self.scene;
        let Some(renderer) = st.dots.renderer.as_mut() else {
            return (None, waiting && (st.making.is_some() || ring.is_some()));
        };
        let mut u = dots::Uniforms {
            size: [w, h],
            scale: window.scale_factor(),
            ring: ring.map_or(-1., |t| t as f32),
            motion: if motion { 1. } else { 0. },
            around: [w / 2., top + half, BOX_WIDTH / 2., half],
            corner: BOX_RADIUS,
            pitch: dots::EDITOR.0 / 16.,
            leave: -1.,
            accent: rgba4(accent),
            ..Default::default()
        };
        if let Some(m) = &mut st.making {
            if !m.ready {
                m.ready = true;
                let points = dots::words(&m.lines, m.size * WORDS_LINE, m.size, (w, h));
                renderer.start(&points);
                renderer.set_looks(&dots::look(m.layout, accent), &dots::look(m.layout, accent));
            }
            // One layout after another while the editor is in sight.
            if let Some(at) = m.changing
                && now - at > dots::MORPH_SECONDS
            {
                m.layout = (m.layout + 1) % dots::LAYOUTS;
                m.changing = None;
                m.rested = now;
                renderer.set_looks(&dots::look(m.layout, accent), &dots::look(m.layout, accent));
            }
            if m.changing.is_none()
                && m.leaving.is_none()
                && motion
                && shot.seen > 0.5
                && now - m.at > MADE_SECONDS
                && now - m.rested > dots::REST_SECONDS
            {
                m.changing = Some(now);
                renderer.set_looks(&dots::look(m.layout, accent), &dots::look(m.layout + 1, accent));
            }
            u.time = (now - m.at) as f32;
            u.turn = if m.lines.is_empty() { -4. } else { TURN };
            u.morph = m.changing.map_or(0., |at| (now - at) as f32);
            u.leave = m.leaving.map_or(-1., |at| (now - at) as f32);
            u.fade = shot.seen;
            u.shot = [shot.x, shot.y, dots::EDITOR.0 * shot.scale, dots::EDITOR.1 * shot.scale];
        }
        if u.fade <= 0.002 && ring.is_none() {
            st.texture = None;
            return (None, false);
        }
        if let Some(texture) = renderer.render(u) {
            st.texture = Some(texture);
        }
        let texture = st.texture.clone();
        let layer = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Some(texture) = texture {
                    window.paint_texture(bounds, texture);
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element();
        (Some(layer), motion || ring.is_some() || u.leave >= 0. || u.time < 6.)
    }

    /// "Building your editor" at the window's top while setup goes on, then
    /// the way to see it.
    fn pill_over(
        &mut self,
        scene: &Scene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ready = scene.build == Build::Ready;
        let on = matches!(scene.page, Page::Account | Page::Speech)
            && matches!(scene.build, Build::Working | Build::Ready);
        let p = self.shown(SCENE_KEY, on, Preset::Show, window);
        let q = self.shown(SCENE_KEY + 1, ready, Preset::Show, window);
        if p < 0.01 {
            return None;
        }
        let t = self.tokens.clone();
        let c = &t.colors;
        const BUILDING: &str = "Building your editor";
        const READY: &str = "Your editor is ready";
        let measure = |s: &str, w: &mut Window| text_width(s, 14., FontWeight::MEDIUM, w);
        let (working, done) = (
            measure(BUILDING, window) + 54.,
            measure(READY, window) + measure("View", window) + 64.,
        );
        let width = mix(working, done, q);
        let spin = self.scene_motion() && !ready;
        if spin && self.clock.is_none() {
            window.request_animation_frame();
        }
        let label = if ready { "Your editor is ready. View" } else { BUILDING };
        let lead = if ready {
            crate::symbol::symbol("checkmark", 13., Weight::Semibold, c.accent, window).into_any_element()
        } else {
            spinner(if spin { self.time() } else { 0. }, &t).into_any_element()
        };
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(12. - 6. * (1. - p)))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("welcome-build")
                        .debug_selector(|| "welcome-build".into())
                        .role(if ready { Role::Button } else { Role::Status })
                        .aria_label(label)
                        .w(px(width))
                        .h(px(36.))
                        .rounded(px(18.))
                        .overflow_hidden()
                        .bg(rgb(0x000000))
                        .border(px(0.5))
                        .border_color(rgba(alpha(0xffffff, 0.24)))
                        .opacity(p.clamp(0., 1.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .whitespace_nowrap()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(c.text))
                        .child(lead)
                        .child(if ready { READY } else { BUILDING })
                        .when(ready, |d| {
                            d.child(div().text_color(rgb(link(c.accent))).child("View"))
                                .tab_index(0)
                                .on_click(cx.listener(|v, _, _, cx| v.act("view", cx)))
                        }),
                )
                .into_any_element(),
        )
    }

    fn fade_controls(&mut self, page: Page, alpha: f32, cx: &mut Context<Self>) {
        let prefix = format!("{page:?}/");
        for (key, control) in &self.scene.controls {
            if key.starts_with(&prefix) {
                control.update(cx, |c, cx| {
                    if (c.alpha - alpha).abs() > 0.001 {
                        c.alpha = alpha;
                        cx.notify();
                    }
                });
            }
        }
    }
    /// The way on, or Back: one button that stays while the pages change.
    fn standing(
        &mut self,
        page: Page,
        button: &welcome::Button,
        look: Glass,
        seen: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let drawn = self.glass(page, button, look, window, cx);
        if let Some(control) = stands(look).and_then(|key| self.scene.controls.get(key)) {
            control.update(cx, |c, _| c.alpha = seen);
        }
        div().opacity(seen).child(drawn)
    }
    /// A button of the system's glass, made once per page and label.
    fn glass(
        &mut self,
        page: Page,
        button: &welcome::Button,
        look: Glass,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = matches!(look, Glass::Main(..));
        let busy = main && self.frame.busy;
        let id = button.id.clone();
        if !crate::text::available(window) {
            return self.drawn_glass(button, look, cx);
        }
        let identifier = format!("welcome-{}", button.id);
        let stands = stands(look);
        let key = match stands {
            Some(key) => key.to_owned(),
            None => format!("{page:?}/{}/{}", button.id, button.label),
        };
        if let Some(control) = self.scene.controls.get(&key) {
            control.update(cx, |c, cx| {
                if stands.is_some() && look != Glass::Back {
                    c.stand_for(&button.label, &identifier);
                }
                c.set_busy(busy);
                c.update(&serde_json::Value::Null, &[], !button.enabled, cx)
            });
            return control.clone().into_any_element();
        }
        let tokens = self.tokens.clone();
        let default = main && self.frame.default.as_deref() == Some(&button.id);
        let control = cx.new(|cx| {
            let mut control = NativeControl::new(
                ControlSpec {
                    kind: Kind::Push,
                    label: &button.label,
                    identifier: &identifier,
                    value: &serde_json::Value::Null,
                    options: vec![],
                    disabled: !button.enabled,
                    default,
                    destructive: false,
                    inline: false,
                    quiet: false,
                    pull: false,
                    tint: main.then_some(tokens.colors.accent),
                    symbol: (look == Glass::Back).then_some("chevron.left"),
                    glass: true,
                    well: false,
                },
                &tokens,
                window,
                cx,
            );
            match look {
                Glass::Main(w, h) => control.glass_capsule(Some(w), h, true),
                Glass::Other(w, h) => control.glass_capsule(Some(w), h, false),
                Glass::Back => control.glass_circle(BACK, &button.label),
            }
            control.set_busy(busy);
            if button.id == "google"
                && let Some(mark) = google_mark()
            {
                control.set_leading_image(&mark);
            }
            control
        });
        cx.subscribe(&control, move |v: &mut Self, _, _: &serde_json::Value, cx| {
            if stands.is_some() && look != Glass::Back {
                // One button for every page: it does what this page's does.
                let now = v.frame.scene.as_ref().map(|s| s.page);
                if now.is_some_and(has_main)
                    && let Some(id) = main_button(&v.frame).map(|b| b.id.clone())
                {
                    v.act(&id, cx);
                }
            } else if stands.is_some() || v.scene.page == Some(page) {
                // A page on its way out takes no more presses.
                v.act(&id, cx);
            }
        })
        .detach();
        self.scene.controls.insert(key, control.clone());
        control.into_any_element()
    }
    /// The same button where there is no AppKit (a headless drawing).
    fn drawn_glass(&self, button: &welcome::Button, look: Glass, cx: &mut Context<Self>) -> AnyElement {
        let c = &self.tokens.colors;
        let id = button.id.clone();
        let (w, h) = match look {
            Glass::Main(w, h) | Glass::Other(w, h) => (Some(w), h),
            Glass::Back => (Some(BACK), BACK),
        };
        let main = matches!(look, Glass::Main(..)) && button.enabled;
        div()
            .id(SharedString::from(format!("welcome-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("welcome-{id}")
            })
            .role(Role::Button)
            .aria_label(button.label.clone())
            .aria_disabled(!button.enabled)
            .tab_index(0)
            .when_some(w, |d, w| d.w(px(w)))
            .when(w.is_none(), |d| d.px(px(16.)))
            .h(px(h))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(BOX_TEXT))
            .font_weight(FontWeight::MEDIUM)
            .bg(if main { rgb(c.accent) } else { rgba(alpha(c.text, 0.12)) })
            .border(px(0.5))
            .border_color(rgba(alpha(0xffffff, 0.2)))
            .when(!button.enabled, |d| d.text_color(rgb(c.muted)))
            .when(button.enabled, |d| {
                d.on_click(cx.listener(move |v, _, _, cx| v.act(&id, cx)))
            })
            .child(if look == Glass::Back { "‹".into() } else { button.label.clone() })
            .into_any_element()
    }
    /// A way past the page's own action: its words alone, no glass.
    fn words_button(&self, page: Page, button: &welcome::Button, cx: &mut Context<Self>) -> AnyElement {
        let c = &self.tokens.colors;
        let (id, ink) = (button.id.clone(), c.text);
        let name = format!("welcome-{id}");
        div()
            .id(SharedString::from(name.clone()))
            .debug_selector(move || name)
            .role(Role::Button)
            .aria_label(button.label.clone())
            .tab_index(0)
            .h(px(QUIET_HEIGHT))
            .px(px(12.))
            .flex()
            .items_center()
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(c.secondary))
            .hover_style(move |s| s.text_color(rgb(ink)))
            .child(button.label.clone())
            .on_click(cx.listener(move |v, _, _, cx| {
                // A page on its way out takes no more presses.
                if v.scene.page == Some(page) {
                    v.act(&id, cx);
                }
            }))
            .into_any_element()
    }
    /// The page's way past its action, under it at the window's foot.
    fn past(&self, frame: &Frame, page: Page, ids: &[&str], cx: &mut Context<Self>) -> Option<Div> {
        let button = frame.buttons.iter().find(|b| ids.contains(&b.id.as_str()))?;
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(24.))
                .flex()
                .justify_center()
                .child(self.words_button(page, button, cx)),
        )
    }
    fn scene_button(
        &mut self,
        frame: &Frame,
        page: Page,
        id: &str,
        look: Glass,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let button = frame.buttons.iter().find(|b| b.id == id)?.clone();
        Some(self.glass(page, &button, look, window, cx))
    }

    /// `frame`'s page. `here`: the page shown, not one on its way out.
    fn page(
        &mut self,
        frame: &Frame,
        scene: &Scene,
        part: Part,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let page = div().absolute().inset_0();
        match scene.page {
            Page::Ask | Page::Yours => self.prompt_page(page, frame, scene, part, here, window, cx),
            Page::Building => {
                let edit = self.past(frame, scene.page, &["edit"], cx);
                self.said(page.flex().flex_col().items_center().pt(px(404.)), frame, 3.)
                    .children(edit)
            }
            Page::Account => self.account_page(page, frame, scene, window, cx),
            Page::Speech => self.speech_page(page, frame, scene, window, cx),
            Page::Done => {
                self.said(page.flex().flex_col().items_center().pt(px(HEAD)), frame, 3.)
                    .children(frame.error.clone().map(|e| self.error_line(e)))
            }
        }
    }
    fn error_line(&self, error: String) -> Div {
        div()
            .mt(px(6.))
            .text_size(px(13.))
            .text_color(rgb(self.tokens.colors.danger))
            .child(error)
    }
    /// A page's title and line, `gap` apart, centred.
    fn said(&self, page: Div, frame: &Frame, gap: f32) -> Div {
        page.child(
            div()
                .id("welcome-title")
                .debug_selector(|| "welcome-title".into())
                .role(Role::Heading)
                .aria_label(frame.title.clone())
                .flex_none()
                .map(heading)
                .child(frame.title.clone()),
        )
        .when(!frame.line.is_empty(), |d| {
            d.child(
                div()
                    .id("welcome-line")
                    .role(Role::Label)
                    .aria_label(frame.line.clone())
                    .flex_none()
                    .mt(px(gap))
                    .max_w(px(460.))
                    .text_center()
                    .text_size(px(15.))
                    .line_height(px(20.))
                    .text_color(rgb(self.tokens.colors.secondary))
                    .child(frame.line.clone()),
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn prompt_page(
        &mut self,
        page: Div,
        frame: &Frame,
        scene: &Scene,
        part: Part,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let now = self.now();
        let motion = self.scene_motion();
        let yours = scene.page == Page::Yours;
        // The box arrives, then rides down as the editor joins it.
        let age = self.scene.started.map_or(0., |at| now - at);
        let intro = scene.intro && here;
        let arrive = if intro && part != Part::Together {
            if motion { curve((age - BOX_AT) / 0.8) } else { smooth((age - BOX_AT) / 0.2) }
        } else {
            1.
        };
        if part == Part::Editor || arrive <= 0. {
            return page;
        }
        let (top, joined) = self.ride(scene.page, part, window);
        let sent = !here && scene.request.is_empty();
        let composer = scene.composer.clone().map(|composer| {
            self.composer(&composer, here, sent, arrive, window, cx)
        });
        // The title rides on the box, so the box never crosses it, and shows
        // once it is under the editor.
        let title_top = if yours { 386. } else { 397. };
        let behind = self.box_top(scene.page, Part::Together) - top;
        let mut page = page.child(
            self.said(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(title_top - behind))
                    .opacity(smooth((f64::from(joined) - 0.72) / 0.26))
                    .flex()
                    .flex_col()
                    .items_center(),
                frame,
                3.,
            ),
        );
        let height = self.box_height();
        page = page.child(
            div()
                .absolute()
                .left(px((window_size().0 - BOX_WIDTH) / 2.))
                .top(px(top + if motion { 10. * (1. - arrive) } else { 0. }))
                .w(px(BOX_WIDTH))
                .opacity(arrive)
                .children(composer),
        );
        if joined < 0.5 {
            return page;
        }
        let under = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(top + height + 14.))
            .flex()
            .justify_center()
            .gap(px(10.));
        if yours {
            let undo = self.scene_button(frame, scene.page, "undo", Glass::Other(PAIR.0, PAIR.1), window, cx);
            let go = self.scene_button(frame, scene.page, "continue", Glass::Main(PAIR.0, PAIR.1), window, cx);
            page.child(under.children(undo).children(go))
        } else {
            let keep = frame.buttons.iter().find(|b| b.id == "keep").cloned();
            page.child(
                under
                    .opacity(smooth((f64::from(joined) - 0.72) / 0.26))
                    .children(keep.map(|b| self.words_button(scene.page, &b, cx))),
            )
        }
    }

    fn box_height(&self) -> f32 {
        let field = self.scene.field_height.max(BOX_TEXT * 1.5 + 14.);
        BOX_PAD + field + BOX_FOOT + BOX_ROW + BOX_FOOT
    }
    /// The Agent panel's prompt box (`js/v4/panels/agent/view.tsx` ›
    /// Composer), a quarter larger: the draft over one row of the model, its
    /// effort, approvals and Send.
    fn composer(
        &mut self,
        composer: &Composer,
        here: bool,
        sent: bool,
        arrive: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if here {
            if composer.ask != self.scene.asked {
                self.scene.asked = composer.ask;
                self.scene.menu = Some("model");
            }
            let has = composer.agent.is_some();
            // Connected from the menu: it has done its work.
            if has && !self.scene.had_agent && self.scene.menu == Some("model") {
                self.scene.menu = None;
            }
            self.scene.had_agent = has;
        }
        let mut t = self.tokens.clone();
        t.typography.body = BOX_TEXT;
        t.metrics.composer_max_lines = BOX_LINES;
        let c = t.colors.clone();
        let empty = composer.text.trim().is_empty();
        let idea = composer.ideas.get(self.scene.idea % composer.ideas.len().max(1)).cloned().unwrap_or_default();
        let editor = if here && arrive >= 0.999 && crate::text::available(window) {
            self.request_field(composer, &idea, &t, window, cx)
        } else {
            // The field's own place and ink, so its text holds still as the
            // field takes over from this drawing of it.
            let (left, top) = crate::text::COMPOSER_TEXT_ORIGIN;
            div()
                .px(px(left))
                .py(px(top))
                .min_h(px(BOX_TEXT * 1.5 + 2. * top))
                .text_size(px(BOX_TEXT))
                .line_height(px(BOX_TEXT * 1.5))
                .text_color(rgb(if empty { c.faint } else { c.text }))
                .when(!sent && here, |d| d.child(if empty { idea } else { composer.text.clone() }))
                .into_any_element()
        };
        let agent = match &composer.agent {
            Some((mark, name)) => vec![
                div().mr(px(7.)).child(mark_of(mark, 17., &c, window)).into_any_element(),
                div().text_color(rgb(c.secondary)).child(name.clone()).into_any_element(),
            ],
            None => vec![
                div().mr(px(5.)).child(mark_of("provider.claude", 17., &c, window)).into_any_element(),
                div().mr(px(7.)).child(mark_of("provider.chatgpt", 17., &c, window)).into_any_element(),
                div().text_color(rgb(c.text)).child("Connect a subscription").into_any_element(),
            ],
        };
        let ready = !empty && here;
        let model = self.box_part("model", "Model", agent, composer, &c, window, cx);
        let effort = composer.effort.clone().map(|e| {
            let words = div().text_color(rgb(c.muted)).child(e).into_any_element();
            self.box_part("effort", "Reasoning effort", vec![words], composer, &c, window, cx)
        });
        let access = {
            let words = div().text_color(rgb(c.muted)).child(composer.access.clone()).into_any_element();
            self.box_part("access", "Approvals", vec![words], composer, &c, window, cx)
        };
        let send = div()
            .id("welcome-request-send")
            .debug_selector(|| "welcome-request-send".into())
            .role(Role::Button)
            .aria_label("Send")
            .aria_disabled(!ready)
            .tab_index(0)
            .flex_none()
            .size(px(BOX_ROW))
            .rounded(px(BOX_RADIUS - 2.5))
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(if ready { c.text } else { c.composer_send_idle }))
            .child(crate::symbol::symbol(
                "composer.send",
                17.,
                Weight::Regular,
                if ready { c.floating } else { c.muted },
                window,
            ))
            .when(ready, |d| d.on_click(cx.listener(|v, _, _, cx| v.act("send", cx))));
        div()
            .id("welcome-composer")
            .debug_selector(|| "welcome-composer".into())
            .role(Role::Group)
            .aria_label(composer.label.clone())
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(BOX_RADIUS))
            .bg(rgb(c.floating))
            .border(px(1.))
            .border_color(rgb(c.hairline))
            .child(div().px(px(BOX_PAD)).pt(px(BOX_PAD)).child(editor))
            .child(
                div()
                    .h(px(BOX_ROW))
                    .mt(px(BOX_FOOT))
                    .mb(px(BOX_FOOT))
                    .pl(px(BOX_PAD))
                    .pr(px(BOX_FOOT))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(BOX_TEXT))
                    .whitespace_nowrap()
                    .child(model)
                    .children(effort)
                    .child(access)
                    .child(div().flex_1())
                    .child(send),
            )
            .into_any_element()
    }
    /// The draft: a real AppKit text view, as the Agent panel's.
    fn request_field(
        &mut self,
        composer: &Composer,
        idea: &str,
        t: &Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = match &self.scene.field {
            Some((field, seen)) => {
                let (field, seen) = (field.clone(), *seen);
                field.update(cx, |f, cx| {
                    f.set_placeholder(idea);
                    if seen != composer.revision {
                        f.set_value_from_host(&composer.text, composer.revision, cx);
                    }
                });
                field
            }
            None => {
                let field = cx.new(|cx| {
                    let mut field = TextField::new(
                        TextKind::Composer,
                        &composer.label,
                        &composer.text,
                        t.clone(),
                        window,
                        cx,
                    );
                    field.set_bare(true);
                    field.set_placeholder(idea);
                    field
                });
                cx.subscribe(&field, |v: &mut Self, _, event: &TextEvent, cx| match event {
                    TextEvent::Changed(text) | TextEvent::Committed(text) => {
                        v.act(&format!("field:request:{text}"), cx);
                    }
                    // Return sends, as the Agent panel's does.
                    TextEvent::Submitted(text) => {
                        v.act(&format!("field:request:{text}"), cx);
                        v.act("send", cx);
                    }
                    // Tab takes the idea shown in an empty box.
                    TextEvent::Key("tab") => {
                        v.take_idea(cx);
                        if let Some((field, _)) = v.scene.field.clone() {
                            cx.defer(move |cx| field.update(cx, |f, cx| f.begin_editing(cx)));
                        }
                    }
                    TextEvent::Key("escape") => {
                        v.scene.menu = None;
                        cx.notify();
                    }
                    _ => {}
                })
                .detach();
                let focus = field.clone();
                window.defer(cx, move |_, cx| {
                    focus.update(cx, |f, cx| f.begin_editing(cx));
                });
                self.run_ideas(cx);
                field
            }
        };
        self.scene.field = Some((field.clone(), composer.revision));
        let height = field.read(cx).composer_height(window);
        if (height - self.scene.field_height).abs() > 0.5 {
            self.scene.field_height = height;
            window.request_animation_frame();
        }
        field.into_any_element()
    }
    fn take_idea(&self, cx: &mut Context<Self>) {
        let composer = self.frame.scene.as_ref().and_then(|s| s.composer.as_ref());
        if let Some(composer) = composer.filter(|c| c.text.is_empty() && !c.ideas.is_empty()) {
            let idea = composer.ideas[self.scene.idea % composer.ideas.len()].clone();
            self.act(&format!("idea:{idea}"), cx);
        }
    }
    /// The ideas in an empty box take turns.
    fn run_ideas(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.scene.ideas_running, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs_f64(IDEA_SECONDS))
                    .await;
                let go = this.update(cx, |v, cx| {
                    let composer = v.frame.scene.as_ref().and_then(|s| s.composer.as_ref());
                    let open = composer.is_some();
                    if composer.is_some_and(|c| c.text.is_empty()) {
                        v.scene.idea = v.scene.idea.wrapping_add(1);
                        cx.notify();
                    }
                    v.scene.ideas_running = open;
                    open
                });
                if !go.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }
    /// One part of the box's row: its words, a chevron, and its menu over it.
    #[allow(clippy::too_many_arguments)]
    fn box_part(
        &mut self,
        id: &'static str,
        name: &str,
        words: Vec<AnyElement>,
        composer: &Composer,
        c: &pm_design::Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.scene.menu == Some(id);
        let (title, rows, width) = match id {
            "model" => (Some(composer.agents_title.clone()), &composer.agents, 400.),
            "effort" => (None, &composer.efforts, 170.),
            _ => (None, &composer.accesses, 380.),
        };
        let menu = open.then(|| self.box_menu(id, title, rows, width, c, window, cx));
        div()
            .id(SharedString::from(format!("welcome-composer-{id}")))
            .debug_selector(move || format!("welcome-composer-{id}"))
            .role(Role::Button)
            .aria_label(name.to_owned())
            .aria_expanded(open)
            .tab_index(0)
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .h(px(BOX_ROW))
            .px(px(8.))
            .rounded(px(BOX_RADIUS - 2.5))
            .when(open, |d| d.bg(rgb(c.hairline)))
            .hover_style(|s| s.bg(rgb(c.hairline)))
            .on_click(cx.listener(move |v, _, _, cx| {
                let now = v.now();
                let just = v.scene.closed.take().is_some_and(|(k, at)| k == id && now - at < 0.4);
                v.scene.menu = if just || v.scene.menu == Some(id) { None } else { Some(id) };
                cx.notify();
            }))
            .children(words)
            .child(div().ml(px(5.)).child(crate::symbol::symbol(
                "composer.chevron",
                12.,
                Weight::Regular,
                c.muted,
                window,
            )))
            .children(menu)
            .into_any_element()
    }
    #[allow(clippy::too_many_arguments)]
    fn box_menu(
        &mut self,
        id: &'static str,
        title: Option<String>,
        rows: &[MenuRow],
        width: f32,
        c: &pm_design::Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let spin = self.scene_motion() && rows.iter().any(|r| r.busy);
        if spin && self.clock.is_none() {
            window.request_animation_frame();
        }
        let time = if spin { self.time() } else { 0. };
        let radius = 12.5;
        let inner = self.tokens.radius.nested(radius, 5.);
        let mut list = div()
            .id("welcome-composer-menu")
            .debug_selector(|| "welcome-composer-menu".into())
            .role(Role::Menu)
            .occlude()
            .w(px(width))
            .p(px(5.))
            .rounded(px(radius))
            .bg(rgb(c.floating))
            .border(px(0.75))
            .border_color(rgb(c.hairline))
            .shadow(vec![BoxShadow {
                color: hsla(0., 0., 0., 0.55).into(),
                offset: point(px(0.), px(14.)),
                blur_radius: px(40.),
                spread_radius: px(0.),
                inset: false,
            }])
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(move |v, _, _, cx| {
                if v.scene.menu == Some(id) {
                    v.scene.menu = None;
                    v.scene.closed = Some((id, v.now()));
                    cx.notify();
                }
            }))
            // The window's own controls and draft stay under it.
            .child(
                canvas(
                    |_, _, _| (),
                    |bounds, _, window, _| crate::native_control::occlude_native_overlay(bounds, window),
                )
                .absolute()
                .inset_0(),
            );
        if let Some(title) = title {
            list = list.child(
                div()
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(7.))
                    .text_size(px(13.))
                    .text_color(rgb(c.muted))
                    .child(title),
            );
        }
        for row in rows {
            let action = row.action.clone();
            // Connecting shows its progress in the row.
            let stays = row.stays || row.action.starts_with("connect:");
            let mark = row
                .mark
                .as_deref()
                .map(|m| div().flex_none().mr(px(12.)).child(mark_of(m, 22., c, window)));
            let end = if row.busy {
                Some(spinner(time, &self.tokens).into_any_element())
            } else if row.checked {
                Some(
                    crate::symbol::symbol("checkmark", 13., Weight::Semibold, c.accent, window)
                        .into_any_element(),
                )
            } else {
                row.pill.clone().map(|pill| {
                    let own = row.pill_action.clone();
                    div()
                        .id(SharedString::from(format!("welcome-menu-pill-{}", row.action)))
                        .flex_none()
                        .h(px(27.))
                        .px(px(11.))
                        .rounded(px(7.5))
                        .bg(rgba(alpha(c.text, 0.12)))
                        .flex()
                        .items_center()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(pill.clone())
                        .when_some(own, |d, own| {
                            d.role(Role::Button)
                                .aria_label(pill)
                                .tab_index(0)
                                .hover_style(|s| s.bg(rgba(alpha(c.text, 0.2))))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    cx.stop_propagation();
                                    v.act(&own, cx);
                                }))
                        })
                        .into_any_element()
                })
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("welcome-menu-{}", row.action)))
                    .debug_selector({
                        let action = row.action.clone();
                        move || format!("welcome-menu-{action}")
                    })
                    .role(Role::MenuItem)
                    .aria_label(row.label.clone())
                    .tab_index(0)
                    .min_h(px(if row.detail.is_some() { 52. } else { 32. }))
                    .px(px(10.))
                    // A model stands under its provider's name.
                    .when(row.under, |d| d.pl(px(44.)))
                    .py(px(5.))
                    .rounded(px(inner))
                    .flex()
                    .items_center()
                    .hover_style(|s| s.bg(rgb(c.hairline)))
                    .children(mark)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(BOX_TEXT))
                                    .line_height(px(20.))
                                    .text_color(rgb(c.text))
                                    .child(row.label.clone()),
                            )
                            .children(row.detail.clone().map(|d| {
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(17.))
                                    .text_color(rgb(c.muted))
                                    .whitespace_normal()
                                    .child(d)
                            })),
                    )
                    .children(end)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        if !stays {
                            v.scene.menu = None;
                        }
                        v.act(&action, cx);
                        cx.notify();
                    })),
            );
        }
        // Over everything, just above the row.
        deferred(div().absolute().left_0().bottom(px(BOX_ROW + 6.)).child(list))
            .priority_auto()
            .into_any_element()
    }

    fn account_page(
        &mut self,
        page: Div,
        frame: &Frame,
        scene: &Scene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let accent = self.tokens.colors.accent;
        let sign_in = frame.sign_in.clone().map(|s| self.sign_in_block(&s, window, cx));
        let google = self.scene_button(frame, scene.page, "google", Glass::Other(FIELD.0, FIELD.1), window, cx);
        let other = self.past(frame, scene.page, &["not_now", "use_other"], cx);
        let glyph = crate::symbol::symbol("person.crop.circle.fill", 60., Weight::Regular, accent, window);
        let page = page
            .flex()
            .flex_col()
            .items_center()
            .pt(px(66.))
            .child(div().size(px(60.)).mb(px(14.)).child(glyph));
        self.said(page, frame, 8.)
            .child(div().w(px(COLUMN)).mt(px(24.)).children(sign_in))
            .children(google.map(|g| div().mt(px(12.)).child(g)))
            .children(frame.fine.clone().map(|fine| {
                div()
                    .mt(px(16.))
                    .w(px(COLUMN))
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgb(self.tokens.colors.muted))
                    .child(fine)
            }))
            .children(other)
    }

    fn speech_page(
        &mut self,
        page: Div,
        frame: &Frame,
        scene: &Scene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = self.tokens.colors.clone();
        let chosen = frame.segments.as_ref().map(|s| s.chosen.clone()).unwrap_or_default();
        let local = chosen == "local";
        let p = self.shown(SCENE_KEY + 3, local, Preset::Show, window);
        let q = self.shown(SCENE_KEY + 4, !local, Preset::Show, window);
        let mut sources = card(&c).id("welcome-sources").role(Role::RadioGroup).aria_label("Transcribe with");
        for (i, source) in scene.sources.iter().enumerate() {
            let on = source.id == chosen;
            let icon = div()
                .flex_none()
                .size(px(ICON))
                .rounded(px(9.))
                .bg(rgba(alpha(c.text, 0.12)))
                .flex()
                .items_center()
                .justify_center()
                .children(source.mark.as_deref().map(|m| mark_of(m, 20., &c, window)));
            sources = sources.children((i > 0).then(|| hair(&c, 63.))).child(
                self.row(source, format!("segment:{}", source.id), ROW, Some(icon), on, window, cx),
            );
        }
        let under = if p >= q {
            let mut models = card(&c)
                .id("welcome-models")
                .debug_selector(|| "welcome-models".into())
                .role(Role::RadioGroup)
                .aria_label("Local model")
                .h(px(MODELS_HEIGHT))
                .overflow_y_scroll()
                .track_scroll(&self.list_scroll)
                .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()));
            for (i, model) in frame.choices.iter().enumerate() {
                let on = frame.chosen.as_ref() == Some(&model.id);
                models = models.children((i > 0).then(|| hair(&c, 18.))).child(
                    self.row(model, format!("choose:{}", model.id), MODEL_ROW, None, on, window, cx),
                );
            }
            // Where there is more to see, the list's edge fades.
            let offset = -f32::from(self.list_scroll.offset().y);
            let room = f32::from(self.list_scroll.max_offset().y);
            let fade = |on: bool| px(if on { wt().list_fade } else { 0. }).into();
            models = models.overflow_fade(Edges::<AbsoluteLength> {
                top: fade(offset > 1.),
                bottom: fade(room == 0. || offset < room - 1.),
                left: px(0.).into(),
                right: px(0.).into(),
            });
            div()
                .top(px(-14. * (1. - p)))
                .opacity(p.clamp(0., 1.))
                .child(models)
                .children(frame.note.clone().map(|note| {
                    div()
                        .id("welcome-note")
                        .role(Role::Label)
                        .aria_label(note.clone())
                        .mt(px(10.))
                        .text_center()
                        .text_size(px(13.))
                        .line_height(px(17.))
                        .text_color(rgb(c.muted))
                        .child(note)
                }))
        } else {
            div()
                .top(px(-14. * (1. - q)))
                .opacity(q.clamp(0., 1.))
                .children(frame.offer.as_ref().map(|offer| {
                    div()
                        .id("welcome-offer")
                        .debug_selector(|| "welcome-offer".into())
                        .role(Role::Group)
                        .aria_label(format!("{}, {} {}", offer.name, offer.price, offer.period))
                        .w_full()
                        .px(px(18.))
                        .pt(px(16.))
                        .pb(px(17.))
                        .rounded(px(CARD_RADIUS))
                        .bg(rgba(alpha(c.text, ink().well)))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .justify_between()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(offer.name.clone())
                                .child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(4.))
                                        .child(offer.price.clone())
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::NORMAL)
                                                .text_color(rgb(c.secondary))
                                                .child(offer.period.clone()),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .mt(px(6.))
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .text_color(if frame.status.is_some() {
                                    rgb(link(c.accent))
                                } else {
                                    rgb(c.secondary)
                                })
                                .child(frame.status.clone().unwrap_or_else(|| offer.note.clone())),
                        )
                }))
        };
        let other = self.past(frame, scene.page, &["not_now"], cx);
        self.said(page.flex().flex_col().items_center().pt(px(HEAD)), frame, 6.)
            .child(div().w(px(COLUMN)).mt(px(20.)).child(sources))
            .child(div().w(px(COLUMN)).mt(px(10.)).child(under.relative()))
            .children(frame.error.clone().map(|e| self.error_line(e)))
            .children(other)
    }
    /// A row of a card: an icon, a name over a line, and a check when chosen.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        choice: &Choice,
        action: String,
        height: f32,
        icon: Option<Div>,
        chosen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = &self.tokens.colors;
        let tall = icon.is_some();
        div()
            .id(SharedString::from(format!("choice-{}", choice.id)))
            .debug_selector({
                let id = choice.id.clone();
                move || format!("choice-{id}")
            })
            .role(Role::RadioButton)
            .aria_label(choice.label.clone())
            .aria_selected(chosen)
            .tab_index(0)
            .flex_none()
            .w_full()
            .h(px(height))
            .pl(px(if tall { 14. } else { 18. }))
            .pr(px(18.))
            .flex()
            .items_center()
            .gap(px(13.))
            .hover_style(|s| s.bg(rgba(alpha(c.text, 0.035))))
            .on_click(cx.listener(move |v, _, _, cx| v.act(&action, cx)))
            .children(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(if tall { 16. } else { 15. }))
                            .line_height(px(if tall { 20. } else { 19. }))
                            .font_weight(FontWeight::MEDIUM)
                            .child(choice.label.clone())
                            .children(choice.badge.clone().map(|badge| {
                                div()
                                    .px(px(6.))
                                    .rounded(px(6.))
                                    .bg(rgba(alpha(c.accent, 0.16)))
                                    .text_size(px(11.))
                                    .line_height(px(17.))
                                    .text_color(rgb(link(c.accent)))
                                    .child(badge)
                            })),
                    )
                    .children(choice.detail.clone().map(|detail| {
                        div()
                            .mt(px(1.))
                            .text_size(px(13.))
                            .line_height(px(17.))
                            .text_color(rgb(c.secondary))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(detail)
                    })),
            )
            .when(chosen, |d| {
                d.child(crate::symbol::symbol("checkmark", 15., Weight::Semibold, c.accent, window))
            })
    }
}

/// `Motion::values` keys of these pages.
const SCENE_KEY: u64 = 0x5160_0100;

fn rgba4(rgb: u32) -> [f32; 4] {
    let part = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.;
    [part(16), part(8), part(0), 1.]
}
fn heading<D: Styled>(d: D) -> D {
    d.text_size(px(30.))
        .line_height(px(36.))
        .font_weight(FontWeight::BOLD)
        .letter_spacing(px(-0.5))
        .text_center()
}
/// The accent as words: lighter, so they read on the dark.
fn link(accent: u32) -> u32 {
    pm_design::mix(accent, 0xffffff, 0.2)
}
fn card(c: &pm_design::Colors) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(CARD_RADIUS))
        .overflow_hidden()
        .bg(rgba(alpha(c.text, ink().well)))
}
fn hair(c: &pm_design::Colors, left: f32) -> Div {
    div()
        .flex_none()
        .h(px(0.5))
        .ml(px(left))
        .mr(px(18.))
        .bg(rgba(alpha(c.text, 0.14)))
}
fn mark_of(name: &str, size: f32, c: &pm_design::Colors, window: &mut Window) -> AnyElement {
    match name {
        "powermove" => crate::brand::app_icon(size, true, window.scale_factor()).into_any_element(),
        "provider.claude" => crate::symbol::symbol(
            name,
            size,
            Weight::Regular,
            crate::scale().colors.brand_claude,
            window,
        )
        .into_any_element(),
        _ => crate::symbol::symbol(name, size, Weight::Regular, c.text, window).into_any_element(),
    }
}
