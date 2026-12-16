//! The storyboard canvas: one GPUI element that paints the board at the
//! display's rate and takes the pointer, the trackpad and the keyboard, with
//! the board's Liquid Glass chrome floating over it. Every edit goes to the
//! [`Board`] as ops, so undo, saving and agents see the same changes.
use crate::{
    board::{self, Author as By, Board},
    camera::{Camera, Rect},
    comments::{Composing, GlassField},
    edit::TextEditor,
    geometry::{self, P},
    input::Gesture,
    media::{MAX_PLAYERS, MediaCache},
    paint::{self, Draft, Fix, Look, Painted, Scene, Sketches, Titles},
    theme,
    tool::Tool,
};
use gpui::{prelude::*, *};
use pm_storyboard::{ArrowStyle, Author, Id, Op, View, geometry::Guide};
use std::{collections::HashSet, path::Path, time::Instant};

/// What the canvas asks of its host.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasEvent {
    /// Redraw frame `id` with image generation.
    Redraw(Id),
    /// Generate Image…: make an image from `prompt` and put it at `at` (a
    /// canvas point, the view's centre when it was asked for).
    Generate { at: (f64, f64), prompt: String },
    /// Stop the redraw of frame `id`, or the image `id` being made.
    Stop(Id),
    /// The Library button.
    Library,
    /// The AI button in the bottom bar was pressed: its host opens its
    /// chooser at `anchor` (window points) and sets the board's model.
    Model { anchor: Bounds<Pixels> },
    /// Something went wrong that the person should hear about.
    Notice(String),
}

/// The project agent's name when available, or the reason to choose or connect one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentModel {
    Ready(String),
    Choose(String),
}

/// How long hover outlines take to leave.
const HOVER_OUT: f64 = 0.12;
/// Zoom steps by key or button: the factor and the time they take.
pub const ZOOM_STEP: f64 = 1.25;
const ZOOM_SECONDS: f64 = 0.18;
/// The furthest out and in the board zooms (the brief's 5 % to 1600 %).
pub const MIN_ZOOM: f64 = Camera::MIN_ZOOM;
pub const MAX_ZOOM: f64 = Camera::MAX_ZOOM;

pub(crate) struct Hover {
    pub id: Id,
    pub left: Option<f64>,
}

pub(crate) struct ZoomTo {
    from: Camera,
    to: Camera,
    start: f64,
}

pub struct Canvas {
    pub(crate) board: Entity<Board>,
    pub(crate) focus: FocusHandle,
    pub(crate) camera: Camera,
    /// The camera has been placed for the board (its saved view, or a fit).
    placed: bool,
    /// How much of the view's top a bar floating over the board covers: a
    /// fit frames the board below it.
    top_inset: f64,
    /// Where the canvas was last painted, in the window.
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) tool: Tool,
    pub(crate) arrow_style: ArrowStyle,
    pub(crate) selected: Vec<Id>,
    pub(crate) hover: Option<Hover>,
    pub(crate) sparkle_hover: Option<Id>,
    /// A tile's Locate… or Try Again under the pointer.
    pub(crate) fix_hover: Option<(Id, Fix)>,
    /// The pointer a handle or element under it asks for (select tool).
    pub(crate) hover_cursor: Option<CursorStyle>,
    pub(crate) gesture: Option<Gesture>,
    /// Space held: the hand, for as long as it is down.
    pub(crate) space: bool,
    /// When Space went down, while a tap of it could still preview the
    /// selection (no drag since).
    pub(crate) space_tap: Option<f64>,
    pub(crate) draft: Option<Draft>,
    pub(crate) guides: Vec<Guide>,
    pub(crate) marquee: Option<Rect>,
    pub(crate) drop_frame: Option<Id>,
    pub(crate) magnets: Option<(Id, Option<pm_storyboard::Side>)>,
    pub(crate) bind: Option<Id>,
    pub(crate) sparkles: Vec<(Id, Bounds<Pixels>)>,
    /// Where the last paint put the selection's corner handles.
    pub(crate) handles: Vec<(pm_storyboard::geometry::Corner, Point<Pixels>)>,
    pub(crate) pins: Vec<(Id, Bounds<Pixels>)>,
    /// Where the last paint put each tile's Locate… and Try Again.
    pub(crate) fixes: Vec<(Id, Fix, Bounds<Pixels>)>,
    /// The element the open menu is for, and the Open sheet that locates a
    /// file, while it is open.
    pub(crate) menu_for: Option<Id>,
    pub(crate) locating: Option<crate::locate::Locating>,
    pub(crate) media: MediaCache,
    sketches: Sketches,
    titles: Titles,
    /// Clips the person paused: they stay paused until played again.
    pub(crate) paused: HashSet<Id>,
    pub(crate) playing: Vec<Id>,
    /// Each refresh is looked at for a clip frame due ([`Self::await_frame`]).
    awaiting_frame: bool,
    /// The clip the person listens to: it plays with its sound, the others
    /// silent.
    pub(crate) heard: Option<Id>,
    /// The clip under the pointer and how far across it (0–1): its frames
    /// follow the pointer.
    pub(crate) skim: Option<(Id, f64)>,
    pub(crate) downloads: crate::youtube::Downloads,
    /// The HTML page in use, live over its element.
    pub(crate) live: Option<crate::live::Live>,
    /// The sheet asking for a YouTube link, while it is open.
    pub(crate) link_sheet: Option<crate::youtube::LinkSheet>,
    pub(crate) editor: Option<TextEditor>,
    pub(crate) open_comment: Option<Id>,
    /// Resolved threads show their pins (the comment tool's Show Resolved
    /// Comments).
    pub(crate) show_resolved: bool,
    /// The open thread's messages, scrolling on their own.
    pub(crate) thread_scroll: ScrollHandle,
    /// The selection's style menu (a secondary click), once it has opened.
    pub(crate) style_menu: Option<crate::style::StyleMenu>,
    pub(crate) zoom_to: Option<ZoomTo>,
    /// The sketch new strokes join while the draw tool stays picked.
    pub(crate) sketch_into: Option<Id>,
    /// Numbers each gesture, so its edits coalesce into one undo step.
    pub(crate) gestures: u64,
    /// Who the person is, for their comments.
    pub(crate) person: Author,
    pub(crate) chrome: Option<crate::chrome::Chrome>,
    /// The AI the host would use when the board names none.
    pub(crate) agent_model: AgentModel,
    /// The window's AppKit view, which native text views join.
    pub(crate) host: Option<objc2::rc::Retained<objc2_app_kit::NSView>>,
    pub(crate) comment_field: Option<GlassField>,
    /// What the storyboard's AI is making, and Generate Image…'s field.
    pub(crate) ai: crate::ai::Ai,
    /// The comment being written, or the thread being replied to.
    pub(crate) composing: Option<Composing>,
    pub(crate) tokens: pm_design::Tokens,
    /// Measures words off the paint (a hugging text's width as it is typed).
    pub(crate) text_system: std::sync::Arc<WindowTextSystem>,
    epoch: Instant,
    _board: Subscription,
}

impl EventEmitter<CanvasEvent> for Canvas {}

impl Focusable for Canvas {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Canvas {
    pub fn new(board: Entity<Board>, tokens: pm_design::Tokens, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&board, |canvas, _, event: &board::Event, cx| {
            if let board::Event::Changed { touched, removed, created, author } = event {
                let doc = canvas.board.read(cx).doc();
                for id in touched {
                    if let Some(file) = doc.element(*id).and_then(crate::locate::file_of) {
                        canvas.media.follow(*id, Path::new(&file.path));
                    }
                }
                canvas.selected.retain(|id| !removed.contains(id));
                for id in removed {
                    canvas.media.forget(*id);
                    canvas.paused.remove(id);
                }
                if canvas.heard.is_some_and(|h| removed.contains(&h)) {
                    canvas.heard = None;
                }
                if canvas.live.as_ref().is_some_and(|l| removed.contains(&l.id)) {
                    canvas.live = None;
                }
                let landed = canvas.ai.landing.take().is_some_and(|id| created.contains(&id));
                if *author == By::Person && !created.is_empty() && canvas.gesture.is_none() && !landed {
                    canvas.selected = created.clone();
                }
                if canvas.hover.as_ref().is_some_and(|h| removed.contains(&h.id)) {
                    canvas.hover = None;
                }
            }
            cx.notify();
        });
        theme::set_tokens(&tokens);
        let device = metal::Device::system_default();
        let chrome = crate::chrome::Chrome::new(window, cx);
        let comment_field = GlassField::new(window, "Comment", Canvas::comment_field_event, cx);
        let ai = crate::ai::Ai::new(window, cx);
        let mut media = MediaCache::new(device.as_ref());
        let (wake, woken) = async_channel::bounded::<()>(1);
        media.set_waker(move || {
            let _ = wake.try_send(());
        });
        cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            board,
            focus: cx.focus_handle(),
            camera: Camera::default(),
            placed: false,
            top_inset: 0.,
            bounds: Bounds::default(),
            tool: Tool::Select,
            arrow_style: ArrowStyle::Curved,
            selected: Vec::new(),
            hover: None,
            sparkle_hover: None,
            fix_hover: None,
            hover_cursor: None,
            gesture: None,
            space: false,
            space_tap: None,
            draft: None,
            guides: Vec::new(),
            marquee: None,
            drop_frame: None,
            magnets: None,
            bind: None,
            sparkles: Vec::new(),
            handles: Vec::new(),
            pins: Vec::new(),
            fixes: Vec::new(),
            menu_for: None,
            locating: None,
            media,
            sketches: Sketches::default(),
            titles: Titles::default(),
            paused: HashSet::new(),
            playing: Vec::new(),
            awaiting_frame: false,
            heard: None,
            skim: None,
            downloads: Default::default(),
            live: None,
            link_sheet: None,
            editor: None,
            open_comment: None,
            show_resolved: false,
            thread_scroll: ScrollHandle::new(),
            style_menu: None,
            zoom_to: None,
            sketch_into: None,
            gestures: 0,
            person: Author::person("You"),
            chrome,
            agent_model: AgentModel::Choose("Choose a model for the project agent.".into()),
            host: crate::chrome::gpui_view(window),
            comment_field,
            ai,
            composing: None,
            tokens,
            text_system: window.text_system().clone(),
            epoch: Instant::now(),
            _board: subscription,
        }
    }

    pub fn board(&self) -> &Entity<Board> {
        &self.board
    }

    /// The person's name on their comments.
    pub fn set_person(&mut self, name: &str) {
        if !name.trim().is_empty() {
            self.person = Author::person(name.trim());
        }
    }

    /// The AI the bar can name, or why it needs a choice.
    pub fn set_agent_model(&mut self, model: AgentModel, cx: &mut Context<Self>) {
        if self.agent_model != model {
            self.agent_model = model;
            cx.notify();
        }
    }

    pub fn set_tokens(&mut self, tokens: pm_design::Tokens) {
        theme::set_tokens(&tokens);
        self.tokens = tokens;
    }

    pub fn selection(&self) -> &[Id] {
        &self.selected
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// The clips playing inline now.
    pub fn playing(&self) -> &[Id] {
        &self.playing
    }

    /// The clip the person listens to.
    pub fn heard(&self) -> Option<Id> {
        self.heard
    }

    /// The HTML page in use, live over its element.
    pub fn live_page(&self) -> Option<Id> {
        self.live.as_ref().map(|l| l.id)
    }

    /// The element whose text is being edited, and the text so far.
    pub fn editing(&self) -> Option<(Id, &str)> {
        self.editor.as_ref().map(|e| (e.id, e.value.as_str()))
    }

    /// The comment being written or replied to, if any.
    pub fn composing(&self) -> bool {
        self.composing.is_some()
    }

    /// The thread open, its pin marked.
    pub fn open_thread_id(&self) -> Option<Id> {
        self.open_comment
    }

    /// Whether resolved threads show their pins.
    pub fn shows_resolved(&self) -> bool {
        self.show_resolved
    }

    /// Shows or hides resolved threads' pins (Show Resolved Comments).
    pub fn set_show_resolved(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_resolved = show;
        if !show
            && let Some(id) = self.open_comment
            && self.board.read(cx).doc().comment(id).is_some_and(|c| c.resolved)
        {
            self.close_comment(cx);
        }
        cx.notify();
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    /// Puts the view at `camera` at once (a bench, a test, a restored view).
    pub fn set_camera(&mut self, camera: Camera, cx: &mut Context<Self>) {
        self.zoom_to = None;
        self.placed = true;
        self.camera = Camera { zoom: camera.zoom.clamp(MIN_ZOOM, MAX_ZOOM), ..camera };
        cx.notify();
    }

    pub(crate) fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Applies the person's `ops` as one undo step (or part of the step
    /// `coalesce` names); a refusal is reported, never thrown.
    pub(crate) fn apply(&mut self, ops: Vec<Op>, coalesce: Option<&str>, cx: &mut Context<Self>) -> Option<pm_storyboard::Change> {
        let result = self.board.update(cx, |b, cx| b.apply(&ops, By::Person, coalesce, cx));
        match result {
            Ok(change) => Some(change),
            Err(e) => {
                cx.emit(CanvasEvent::Notice(e.to_string()));
                None
            }
        }
    }

    pub(crate) fn seal(&mut self, cx: &mut Context<Self>) {
        self.board.update(cx, |b, _| b.seal());
    }

    /// The canvas point under a window position.
    pub(crate) fn canvas_point(&self, at: Point<Pixels>) -> P {
        let x = f64::from(f32::from(at.x - self.bounds.origin.x));
        let y = f64::from(f32::from(at.y - self.bounds.origin.y));
        self.camera.to_canvas(x, y)
    }

    /// The canvas point in the middle of the view.
    pub(crate) fn view_middle(&self) -> P {
        self.canvas_point(self.bounds.center())
    }

    /// A window position for a canvas point.
    pub(crate) fn window_point(&self, p: P) -> Point<Pixels> {
        let (x, y) = self.camera.to_screen(p.0, p.1);
        point(self.bounds.origin.x + px(x as f32), self.bounds.origin.y + px(y as f32))
    }

    /// The part of the view no bar covers, in canvas units: below the bar
    /// floating over its top and above the tool bar.
    pub(crate) fn uncovered(&self) -> Rect {
        let (w, h) = self.view_size();
        let top = self.top_inset.min(h / 2.);
        let bottom = f64::from(crate::chrome::BAR_TOP).min((h - top) / 2.);
        let zoom = self.camera.zoom.max(1e-6);
        Rect::new(self.camera.x, self.camera.y + top / zoom, w / zoom, (h - top - bottom).max(0.) / zoom)
    }

    pub(crate) fn view_size(&self) -> (f64, f64) {
        (
            f64::from(f32::from(self.bounds.size.width)),
            f64::from(f32::from(self.bounds.size.height)),
        )
    }

    /// Picks a tool; leaving the draw tool ends its sketch.
    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        if self.tool == tool {
            return;
        }
        if tool != Tool::Sketch {
            self.sketch_into = None;
        }
        self.tool = tool;
        self.magnets = None;
        if tool != Tool::Select {
            self.hover = None;
        }
        self.sync_chrome(cx);
        cx.notify();
    }

    /// Keeps the board's saved view where the camera stands (not an undo
    /// step): the point in the middle of what the bar leaves clear.
    pub(crate) fn remember_view(&mut self, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        if w <= 0. {
            return;
        }
        let (mx, my) = clear_middle(w, h, self.top_inset);
        let view = View {
            x: self.camera.x + mx / self.camera.zoom,
            y: self.camera.y + my / self.camera.zoom,
            zoom: self.camera.zoom,
            ..Default::default()
        };
        self.board.update(cx, |b, cx| b.set_view(view, cx));
    }

    /// Zooms by `factor` about a point in the view, at once (a pinch or a
    /// wheel step follows the fingers without easing).
    pub(crate) fn zoom_about(&mut self, at: (f64, f64), factor: f64, cx: &mut Context<Self>) {
        self.zoom_to = None;
        let target = (self.camera.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.camera.zoom_about(at.0, at.1, target / self.camera.zoom);
        self.sync_chrome(cx);
        cx.notify();
    }

    /// Moves the camera to `to` over 180 ms (keys and buttons).
    pub(crate) fn glide(&mut self, to: Camera, cx: &mut Context<Self>) {
        self.zoom_to = Some(ZoomTo { from: self.camera, to, start: self.now() });
        cx.notify();
    }

    /// Brings `r` (canvas units) into view whole when it isn't: the camera
    /// glides to centre it between the bars at its zoom, zooming out only
    /// when `r` is too big for the view.
    pub(crate) fn reveal(&mut self, r: Rect, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        let top = self.top_inset.min(h / 2.);
        let h = h - top - f64::from(crate::chrome::BAR_TOP);
        if w <= 0. || h <= 0. {
            return;
        }
        let now = self.zoom_to.as_ref().map_or(self.camera, |z| z.to);
        let margin = theme::FIT_MARGIN;
        let s = now.rect_to_screen(&r);
        if s.x >= margin && s.y >= top + margin && s.right() <= w - margin && s.bottom() <= top + h - margin {
            return;
        }
        let mut to = Camera::fit(&r, w, h, margin, now.zoom);
        to.y -= top / to.zoom;
        self.glide(to, cx);
    }

    /// Zooms in or out a step about the view's centre.
    pub fn zoom_step(&mut self, out: bool, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        let base = self.zoom_to.as_ref().map_or(self.camera, |z| z.to);
        let mut to = base;
        let factor = if out { 1. / ZOOM_STEP } else { ZOOM_STEP };
        let target = (base.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        to.zoom_about(w / 2., h / 2., target / base.zoom);
        self.glide(to, cx);
    }

    /// 100 %, about the view's centre.
    pub fn zoom_actual(&mut self, cx: &mut Context<Self>) {
        let (w, h) = self.view_size();
        let mut to = self.camera;
        to.zoom_about(w / 2., h / 2., 1. / self.camera.zoom);
        self.glide(to, cx);
    }

    /// Everything on the board in view (or 100 % at the origin when it is empty).
    pub fn zoom_fit(&mut self, cx: &mut Context<Self>) {
        let content = geometry::content(self.board.read(cx).doc());
        self.fit(content, cx);
    }

    /// The selection in view.
    pub fn zoom_selection(&mut self, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).doc();
        let content = geometry::union(doc, &self.selected).or_else(|| geometry::content(doc));
        self.fit(content, cx);
    }

    fn fit(&mut self, content: Option<Rect>, cx: &mut Context<Self>) {
        let to = match content {
            Some(r) => self.fitted(&r),
            None => {
                let (w, h) = self.view_size();
                Camera { x: -w / 2., y: -h / 2., zoom: 1. }
            }
        };
        self.glide(to, cx);
    }

    /// The bar floating over the board's top covers `top` points of it.
    pub fn set_top_inset(&mut self, top: f64) {
        self.top_inset = top.max(0.);
    }

    /// How much of the view's top the floating bar covers.
    pub(crate) fn top_inset(&self) -> f64 {
        self.top_inset
    }

    /// The camera framing `content` in the part of the view nothing covers.
    fn fitted(&self, content: &Rect) -> Camera {
        let (w, h) = self.view_size();
        let top = self.top_inset.min(h / 2.);
        let mut camera = Camera::fit(content, w, h - top, theme::FIT_MARGIN, 1.);
        camera.y -= top / camera.zoom;
        camera
    }

    /// Places the camera for the board the first time it is drawn: where it
    /// was left, or round everything on it, below the bar either way.
    fn place(&mut self, cx: &App) {
        if self.placed {
            return;
        }
        let (w, h) = self.view_size();
        if w <= 0. || h <= 0. {
            return;
        }
        self.placed = true;
        let doc = self.board.read(cx).doc();
        let view = &doc.view;
        let fresh = view.x == 0. && view.y == 0. && (view.zoom - 1.).abs() < 1e-9;
        self.camera = match geometry::content(doc) {
            Some(content) if fresh => self.fitted(&content),
            _ => {
                let zoom = view.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
                let (mx, my) = clear_middle(w, h, self.top_inset);
                Camera { x: view.x - mx / zoom, y: view.y - my / zoom, zoom }
            }
        };
    }

    fn step_animation(&mut self, window: &mut Window) {
        let Some(z) = &self.zoom_to else { return };
        let t = ((self.now() - z.start) / ZOOM_SECONDS).clamp(0., 1.);
        let e = ease(t);
        let lerp = |a: f64, b: f64| a + (b - a) * e;
        let zoom = (z.from.zoom.ln() + (z.to.zoom.ln() - z.from.zoom.ln()) * e).exp();
        let (w, h) = self.view_size();
        let cx_ = lerp(z.from.x + w / 2. / z.from.zoom, z.to.x + w / 2. / z.to.zoom);
        let cy_ = lerp(z.from.y + h / 2. / z.from.zoom, z.to.y + h / 2. / z.to.zoom);
        self.camera = Camera { x: cx_ - w / 2. / zoom, y: cy_ - h / 2. / zoom, zoom };
        if t >= 1. {
            self.camera = z.to;
            self.zoom_to = None;
        } else {
            window.request_animation_frame();
        }
    }

    /// The hover outline's strength now (it leaves over 120 ms).
    fn hover_strength(&self, window: &mut Window) -> Option<(Id, f32)> {
        let h = self.hover.as_ref()?;
        match h.left {
            None => Some((h.id, 1.)),
            Some(left) => {
                let t = (self.now() - left) / HOVER_OUT;
                if t >= 1. {
                    return None;
                }
                window.request_animation_frame();
                Some((h.id, (1. - t) as f32))
            }
        }
    }

    /// After a paint: plays the clips it found on screen, places the page in
    /// use, starts the downloads the board waits on and lets go of pictures
    /// no longer drawn. The clips that play are those not paused by the
    /// person that are wide enough on screen, and the one listened to at any
    /// size: that one first, then the largest, at most [`MAX_PLAYERS`]; the
    /// rest show their posters.
    fn painted(&mut self, painted: Painted, window: &mut Window, cx: &mut Context<Self>) {
        self.sparkles = painted.sparkles;
        self.handles = painted.handles;
        self.pins = painted.pins;
        self.fixes = painted.fixes;
        self.place_live(painted.live, window);
        let mut clips = painted.footage;
        for c in &clips {
            self.media.prefetch_strip(&c.path, c.drawn);
        }
        let heard = self.heard;
        clips.retain(|c| {
            (c.wide || heard == Some(c.id)) && !self.paused.contains(&c.id) && !self.media.cannot_play(c.id)
        });
        clips.sort_by(|a, b| (Some(b.id) == heard).cmp(&(Some(a.id) == heard)).then(b.area.total_cmp(&a.area)));
        clips.truncate(MAX_PLAYERS);
        let wanted: Vec<Id> = clips.iter().map(|c| c.id).collect();
        for id in &self.playing {
            if !wanted.contains(id) {
                self.media.pause(*id);
            }
        }
        if heard.is_some_and(|h| !wanted.contains(&h)) {
            self.heard = None;
        }
        for c in &clips {
            self.media.play(c.id, &c.path, c.range, c.drawn, self.heard == Some(c.id));
        }
        self.playing = wanted;
        if !self.playing.is_empty() && !self.awaiting_frame {
            self.awaiting_frame = true;
            Self::await_frame(cx.weak_entity(), window);
        }
        self.media.sweep();
        self.sync_downloads(cx);
    }

    /// The page stopped showing (another page, Home or a project came in
    /// front of it): its clips stop and go silent and the page in use
    /// closes, so nothing plays where it can't be seen. The next paint plays
    /// what it finds on screen again; a clip the person paused stays paused.
    pub fn hidden(&mut self, cx: &mut Context<Self>) {
        for id in std::mem::take(&mut self.playing) {
            self.media.pause(id);
        }
        self.heard = None;
        if self.live.take().is_some() {
            cx.notify();
        }
    }

    /// While clips play, looks at each refresh for a new frame due when it
    /// reaches the screen, and paints the board only then: a 30 fps clip
    /// paints it 30 times a second, not at every refresh of the display.
    fn await_frame(this: WeakEntity<Self>, window: &mut Window) {
        window.on_next_frame(move |window, cx| {
            let Some(canvas) = this.upgrade() else { return };
            let wait = canvas.update(cx, |c, cx| {
                if c.playing.is_empty() {
                    c.awaiting_frame = false;
                    return false;
                }
                if !c.media.frame_due(paint::on_screen()) {
                    return true;
                }
                c.awaiting_frame = false;
                cx.notify();
                false
            });
            if wait {
                Self::await_frame(this, window);
            }
        });
    }

    /// The play mark: pauses a playing clip, or plays a paused one with its
    /// sound. The person's pause holds until they play it again.
    pub(crate) fn toggle_play(&mut self, id: Id, cx: &mut Context<Self>) {
        if self.playing.contains(&id) {
            self.paused.insert(id);
            self.media.pause(id);
            if self.heard == Some(id) {
                self.heard = None;
            }
        } else {
            self.paused.remove(&id);
            self.heard = Some(id);
        }
        cx.notify();
    }

    /// Double-click on a clip: listens to it (it plays with its sound, the
    /// others go silent); on the clip listened to, pauses it.
    pub(crate) fn listen(&mut self, id: Id, cx: &mut Context<Self>) {
        if self.heard == Some(id) && self.playing.contains(&id) {
            self.toggle_play(id, cx);
            return;
        }
        self.paused.remove(&id);
        self.heard = Some(id);
        cx.notify();
    }

    /// The speaker mark: hears a playing clip, or silences the one heard.
    pub(crate) fn toggle_sound(&mut self, id: Id, cx: &mut Context<Self>) {
        self.heard = if self.heard == Some(id) { None } else { Some(id) };
        cx.notify();
    }

    /// The pointer over the canvas now.
    fn cursor(&self) -> CursorStyle {
        if self.space || matches!(self.gesture, Some(Gesture::Pan { .. })) {
            return if matches!(self.gesture, Some(Gesture::Pan { .. })) { CursorStyle::ClosedHand } else { CursorStyle::OpenHand };
        }
        if let Some(g) = &self.gesture {
            if let Some(c) = g.cursor() {
                return c;
            }
        }
        if self.tool == Tool::Select {
            if self.sparkle_hover.is_some() {
                return CursorStyle::PointingHand;
            }
            if let Some(c) = self.hover_cursor {
                return c;
            }
        }
        self.tool.cursor(false)
    }

    fn paint_canvas(this: &Entity<Self>, bounds: Bounds<Pixels>, hitbox: &Hitbox, window: &mut Window, cx: &mut App) {
        this.update(cx, |c, cx| {
            c.bounds = bounds;
            c.place(cx);
            let (doc, version) = (c.board.read(cx).shared(), c.board.read(cx).version());
            let hover = c.hover_strength(window);
            let editing = c.editor.as_ref().map(|e| e.id);
            let mut painted = Painted::default();
            let scene = Scene { doc: &doc, version: Some(version), camera: c.camera, origin: bounds.origin, size: bounds.size };
            window.with_content_mask(Some(paint::mask(bounds)), |window| {
                window.paint_quad(PaintQuad::new(bounds).background(theme::hex(theme::CANVAS, 1.)));
                let look = Look {
                    selected: &c.selected,
                    editing,
                    drop_frame: c.drop_frame,
                    hover,
                    sparkle_hover: c.sparkle_hover,
                    fix_hover: c.fix_hover,
                    marquee: c.marquee,
                    guides: &c.guides,
                    draft: c.draft.as_ref(),
                    magnets: c.magnets,
                    bind: c.bind,
                    comments: true,
                    open_comment: c.open_comment,
                    show_resolved: c.show_resolved,
                    new_pin: match &c.composing {
                        Some(Composing::New(on)) => paint::anchor_point(&doc, on).map(|at| (at, c.person.name.as_str())),
                        _ => None,
                    },
                    playing: &c.playing,
                    heard: c.heard,
                    skim: c.skim,
                    live: c.live.as_ref().map(|l| l.id),
                    downloads: Some(&c.downloads),
                    hint: paint::shows_hint(&doc, c.show_resolved) && c.tool == Tool::Select && c.gesture.is_none(),
                };
                paint::board(&scene, &look, &mut c.media, &mut c.sketches, &mut painted, window, cx);
                if let Some(editor) = c.editor.as_mut() {
                    editor.paint(&scene, window, cx);
                }
                paint::overlay(&scene, &look, &mut c.titles, &mut painted, window, cx);
                c.paint_working(&scene, &painted, window, cx);
            });
            c.sketches.retain(&doc);
            drop(doc);
            window.set_cursor_style(c.cursor(), hitbox);
            c.painted(painted, window, cx);
            c.fit_edited(cx);
        });
        let entity = this.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.is_hovered(window) {
                entity.update(cx, |c, cx| c.mouse_down(e, window, cx));
            }
        });
        let entity = this.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                entity.update(cx, |c, cx| c.mouse_move(e, window, cx));
            }
        });
        let entity = this.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                entity.update(cx, |c, cx| c.mouse_up(e, window, cx));
            }
        });
        let entity = this.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &ScrollWheelEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.is_hovered(window) {
                entity.update(cx, |c, cx| c.scroll(e, window, cx));
            }
        });
        let entity = this.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.is_hovered(window) {
                entity.update(cx, |c, cx| c.pinch(e, window, cx));
            }
        });
    }
}

impl Render for Canvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step_animation(window);
        self.sync_chrome(cx);
        let entity = cx.entity();
        let chrome = self.chrome_elements(window, cx);
        let comment = self.comment_element(window, cx);
        let prompt = self.prompt_element(window, cx);
        let notice = self.notice_element(window, cx);
        div()
            .id("storyboard-canvas")
            .key_context("Storyboard")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_drop(cx.listener(|c, paths: &ExternalPaths, window, cx| c.drop_paths(paths.paths(), window, cx)))
            .child(
                gpui::canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| Self::paint_canvas(&entity, bounds, &hitbox, window, cx),
                )
                .absolute()
                .size_full(),
            )
            .children(comment)
            .children(prompt)
            .children(notice)
            .children(chrome)
    }
}

/// The middle of the part of a `w` × `h` view a bar covering its top `top`
/// points leaves clear (as a fit frames it): where a saved view's point
/// stands.
fn clear_middle(w: f64, h: f64, top: f64) -> (f64, f64) {
    let top = top.clamp(0., h / 2.);
    (w / 2., top + (h - top) / 2.)
}

/// cubic-bezier(0.2, 0, 0, 1): quick away, long settle.
pub fn ease(t: f64) -> f64 {
    let (x1, y1, x2, y2) = (0.2, 0., 0., 1.);
    let bez = |t: f64, a: f64, b: f64| 3. * (1. - t).powi(2) * t * a + 3. * (1. - t) * t * t * b + t.powi(3);
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..32 {
        let mid = (lo + hi) / 2.;
        if bez(mid, x1, x2) < t { lo = mid } else { hi = mid }
    }
    bez((lo + hi) / 2., y1, y2)
}

#[cfg(test)]
mod tests {
    use super::{clear_middle, ease};

    #[test]
    fn the_zoom_curve_leaves_quickly_and_settles_at_its_end() {
        assert!(ease(0.).abs() < 1e-6);
        assert!((ease(1.) - 1.).abs() < 1e-6);
        assert!(ease(0.25) > 0.5);
    }

    #[test]
    fn a_saved_view_stands_in_the_middle_of_what_the_bar_leaves_clear() {
        assert_eq!(clear_middle(1200., 800., 0.), (600., 400.));
        assert_eq!(clear_middle(1200., 800., 52.), (600., 426.));
        assert_eq!(clear_middle(1200., 100., 80.), (600., 75.));
    }
}
