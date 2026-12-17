//! Powermove Storyboard's AI. The bar's AI button opens the Agent
//! composer's model picker with the board's two choices under their own
//! headings: its Project Agent (the harnesses' rail, the models the chosen
//! one runs under its account, or what it needs first; a model with
//! reasoning levels lists them next), then its Images, by the account that
//! makes them (each one that can't run now greyed under why), whatever the
//! agent's state. A choice is saved in the board as one undo step, and the
//! bar names it at once; a board that chose no agent model names the one
//! the agent setting's harness runs. Choosing one never chooses the other.
//!
//! A frame's AI button redraws it: the frame alone is pictured, and sent
//! with a prompt made of its words to the board's image model (Aero's
//! catalogue through the Powermove Cloud Worker, or ChatGPT through Codex);
//! the image lands over the frame. Generate Image… lands one in the free
//! place nearest the view's centre, selected and in view. Both name that
//! model before they start; when it can't make images now, the picker
//! opens and says why instead of a job that would fail. Images are saved
//! beside the board, and every wait runs off the main thread.
use crate::session::Controller;
use gpui::*;
use pm_agents::{
    Provider as Harness,
    account::Model,
    imagegen::{self, Code, Failure, Generated as Made, ImageModel, Request},
};
use pm_builtins::AgentPicker;
use pm_storyboard::{Document, Generated, Id, Media, ModelChoice, Op, Provider};
use pm_storyboard_view::{
    Canvas, CanvasEvent,
    ai::{self, ImageMaker, ImageMakers, Maker},
    board::Author,
    camera::Rect,
    canvas::AgentModel,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// The harnesses, as the composer's rail names them.
const HARNESSES: [(Harness, &str); 3] =
    [(Harness::Aero, "Aero"), (Harness::Claude, "Claude Code"), (Harness::Chatgpt, "Codex")];
/// The account headings' order in the picker.
const HEADINGS: [&str; 6] = ["Powermove", "ChatGPT", "OpenAI API key", "Claude", "Anthropic API key", "Development"];
/// The development switch's demo model.
const FAKE_MODEL: &str = "fake/model";
/// What Generate Image… makes: a frame of film.
const GENERATE_ASPECT: &str = "16:9";
/// A redraw's picture: the frame this many pixels on its long side.
const REDRAW_PIXELS: f64 = 2048.;
/// How long a redraw waits for its picture to be painted.
const PICTURE_WAIT: Duration = Duration::from_secs(60);
/// While Powermove is still making an image, or took too long to answer, it
/// is collected again with the same request id (never paid for twice): at
/// most this many times, after the wait it asks for, else a minute.
const COLLECTS: u32 = 2;
const COLLECT_AFTER: Duration = Duration::from_secs(60);
/// How long the catalogue's image models are kept before they are read again.
const IMAGES_KEPT: Duration = Duration::from_secs(300);

/// The storyboard AI in one window.
#[derive(Default)]
pub(crate) struct Ai {
    canvases: Vec<Attached>,
    pick: Option<Pick>,
    picks: u64,
    jobs: Vec<Job>,
    /// The last job's token.
    job_tokens: u64,
    images: Images,
    accounts: Option<(Harness, Option<u64>)>,
    /// The image models are being read again (`images` keeps the list
    /// shown meanwhile).
    rereading: bool,
    /// What can make images, as the canvases were last told.
    makers: Option<ImageMakers>,
    /// A redraw or an image asked for before the image models were known:
    /// it goes on once they are.
    asked: Option<(WeakEntity<Canvas>, Asked)>,
}

enum Asked {
    Redraw(Id),
    Generate((f64, f64), String),
}

struct Attached {
    canvas: WeakEntity<Canvas>,
    _events: Subscription,
    model: Option<(Harness, Option<u64>, Option<String>)>,
}

/// The picker while it is open.
struct Pick {
    id: u64,
    canvas: WeakEntity<Canvas>,
    /// The harness whose card shows.
    harness: Harness,
    /// The model whose reasoning levels show instead of the card.
    levels: Option<Model>,
    /// Each row's value.
    values: Vec<String>,
}

/// A redraw or an image being made: its canvas, what it is (the frame, or
/// the new image's id), its stop, and the token its answer comes back with
/// (a redraw stopped and asked again is another job).
struct Job {
    canvas: EntityId,
    work: Id,
    stop: Arc<AtomicBool>,
    token: u64,
}

/// A window closing stops what its storyboards' AI was making.
impl Drop for Ai {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.stop.store(true, Ordering::Release);
        }
    }
}

/// What the AI is asked for and where it shows on the canvas.
struct Work {
    /// The frame redrawn, or the image made.
    id: Id,
    /// Where a made image will land; none for a redraw.
    place: Option<Rect>,
    /// Where the image lands when its frame went while it was redrawn.
    area: Rect,
    prompt: String,
    /// The new image's id (its file is named for it).
    image: Id,
}

/// The catalogue's image models, as far as they have been read.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Images {
    #[default]
    Unread,
    Reading,
    Listed(Vec<ImageModel>, Instant),
    Failed(String, Instant),
}

/// What the picker shows for one harness: how it stands, the board's
/// choice, and how images can be made.
pub(crate) struct Facts<'a> {
    pub harness: Harness,
    pub picker: &'a AgentPicker,
    /// The model that runs when the board names none.
    pub shown: Option<&'a str>,
    pub chosen: Option<&'a ModelChoice>,
    pub images: &'a Images,
    /// Why ChatGPT can't make images now, or none when it can.
    pub chatgpt: Option<String>,
}

/// An image the AI made, saved beside the board.
struct Saved {
    path: PathBuf,
    made: Made,
    width: u32,
    height: u32,
    bytes: u64,
}

impl Controller {
    /// The canvas of a storyboard page, every time the page draws: its AI's
    /// events come here, and the bar names the AI the board would use.
    pub(crate) fn attach_storyboard_ai(&mut self, canvas: &Entity<Canvas>, cx: &mut Context<Self>) {
        let ai = &mut self.storyboard_ai;
        ai.canvases.retain(|a| a.canvas.upgrade().is_some());
        if !ai.canvases.iter().any(|a| *canvas == a.canvas) {
            let events = cx.subscribe(canvas, |v, canvas, event: &CanvasEvent, cx| v.storyboard_ai_event(&canvas, event, cx));
            ai.canvases.push(Attached { canvas: canvas.downgrade(), _events: events, model: None });
            let makers = ai.makers.clone();
            if let Some(makers) = makers {
                canvas.update(cx, |c, cx| c.set_image_makers(makers, cx));
            }
            if self.storyboard_ai.images == Images::Unread {
                self.read_image_models(false, cx);
            }
        }
        self.follow_storyboard_ai(cx);
        self.storyboard_agent_choice_changed(canvas, cx);
    }

    pub(crate) fn storyboard_agent_choice_changed(&mut self, canvas: &Entity<Canvas>, cx: &mut Context<Self>) {
        if let Some((harness, revision)) = self.storyboard_ai.accounts {
            self.sync_storyboard_agent_button(canvas, harness, revision, cx);
        }
    }

    /// An agent setting or sign-in changed: refresh the open boards' model buttons.
    pub(crate) fn follow_storyboard_ai(&mut self, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else { return };
        let harness = self.agent_harness();
        let revision = runtime.agent_accounts().map(|a| a.revision());
        if self.storyboard_ai.accounts == Some((harness, revision)) {
            return;
        }
        let signed = self.storyboard_ai.accounts.is_some_and(|(_, previous)| previous != revision);
        self.storyboard_ai.accounts = Some((harness, revision));
        let canvases: Vec<_> = self.storyboard_ai.canvases.iter().filter_map(|a| a.canvas.upgrade()).collect();
        for canvas in canvases {
            self.sync_storyboard_agent_button(&canvas, harness, revision, cx);
        }
        // A sign-in changed what can make images: ChatGPT's at once, the
        // catalogue's once it is read again.
        self.tell_image_makers(cx);
        if signed {
            self.read_image_models(true, cx);
        }
    }

    fn sync_storyboard_agent_button(&mut self, canvas: &Entity<Canvas>, default: Harness, revision: Option<u64>, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.as_ref() else { return };
        let Some(attached) = self.storyboard_ai.canvases.iter_mut().find(|a| *canvas == a.canvas) else { return };
        let choice = canvas.read(cx).board().read(cx).doc().model.as_ref().filter(|m| !m.model.is_empty());
        let harness = choice.map_or(default, |choice| harness_named(choice.provider.name()));
        let selected = choice.map(|choice| choice.model.as_str());
        if attached.model.as_ref().is_some_and(|(h, r, model)| (*h, *r, model.as_deref()) == (harness, revision, selected)) {
            return;
        }
        let picker = runtime.agent_picker(harness);
        let button = agent_button(harness, &picker, selected);
        attached.model = Some((harness, revision, selected.map(str::to_owned)));
        canvas.update(cx, |c, cx| c.set_agent_model(button, cx));
    }

    /// Tells each storyboard what can make its images now.
    fn tell_image_makers(&mut self, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else { return };
        let makers = image_makers(&self.storyboard_ai.images, chatgpt_images(&runtime.agent_picker(Harness::Chatgpt)));
        if self.storyboard_ai.makers.as_ref() == Some(&makers) {
            return;
        }
        self.storyboard_ai.makers = Some(makers.clone());
        for canvas in self.storyboard_ai.canvases.iter().filter_map(|a| a.canvas.upgrade()) {
            canvas.update(cx, |c, cx| c.set_image_makers(makers.clone(), cx));
        }
    }

    /// The harness the person chose for agents (Settings), Aero by default.
    fn agent_harness(&self) -> Harness {
        let state = self.kernel.state();
        harness_named(state.settings.get("agentProvider").and_then(|v| v.as_str()).unwrap_or("aero"))
    }

    fn storyboard_ai_event(&mut self, canvas: &Entity<Canvas>, event: &CanvasEvent, cx: &mut Context<Self>) {
        match event {
            CanvasEvent::Model { anchor } => self.open_storyboard_picker(canvas, *anchor, cx),
            CanvasEvent::Redraw(frame) => self.redraw(canvas, *frame, cx),
            CanvasEvent::Generate { at, prompt } => self.generate_image(canvas, *at, prompt, cx),
            CanvasEvent::Stop(work) => self.stop_ai(canvas, *work, cx),
            CanvasEvent::Library | CanvasEvent::Notice(_) => {}
        }
    }

    // The picker.

    fn open_storyboard_picker(&mut self, canvas: &Entity<Canvas>, anchor: Bounds<Pixels>, cx: &mut Context<Self>) {
        // A composer menu still waiting is answered: this picker replaces it.
        self.agent_picked("");
        let doc = canvas.read(cx).board().read(cx).shared();
        let harness = doc
            .model
            .as_ref()
            .filter(|m| !m.model.is_empty())
            .map_or_else(|| self.agent_harness(), |m| harness_named(m.provider.name()));
        self.storyboard_ai.picks += 1;
        let id = self.storyboard_ai.picks;
        self.storyboard_ai.pick = Some(Pick { id, canvas: canvas.downgrade(), harness, levels: None, values: Vec::new() });
        self.read_image_models(false, cx);
        let Some(request) = self.picker_request(cx) else {
            self.storyboard_ai.pick = None;
            return;
        };
        let rect = pm_shell::layout::Rect {
            x: f32::from(anchor.origin.x),
            y: f32::from(anchor.origin.y),
            w: f32::from(anchor.size.width),
            h: f32::from(anchor.size.height),
        };
        let spec = pm_shell::ChooserSpec::from_request(&request);
        self.host.borrow_mut().open_chooser(None, rect, spec, Some(format!("dismissStoryboardPicker:{id}")));
    }

    /// The open picker's request (`ChooserSpec`'s), its rows' values kept for
    /// the choice.
    fn picker_request(&mut self, cx: &App) -> Option<Value> {
        let runtime = self.builtins.runtime.clone()?;
        let pick = self.storyboard_ai.pick.as_ref()?;
        let canvas = pick.canvas.upgrade()?;
        let doc = canvas.read(cx).board().read(cx).shared();
        let (request, values) = match &pick.levels {
            Some(model) => levels(model, doc.model.as_ref()),
            None => {
                let picker = runtime.agent_picker(pick.harness);
                let chatgpt = runtime.agent_picker(Harness::Chatgpt);
                let facts = Facts {
                    harness: pick.harness,
                    picker: &picker,
                    shown: default_model(&picker.models).map(|m| m.id.as_str()),
                    chosen: doc.model.as_ref(),
                    images: &self.storyboard_ai.images,
                    chatgpt: chatgpt_images(&chatgpt),
                };
                picker_rows(&facts)
            }
        };
        self.storyboard_ai.pick.as_mut()?.values = values;
        Some(request)
    }

    /// The open picker's rows again, in place (a harness chosen, the image
    /// models read); false when it closed.
    fn refresh_storyboard_picker(&mut self, cx: &App) -> bool {
        let Some(request) = self.picker_request(cx) else { return false };
        let spec = pm_shell::ChooserSpec::from_request(&request);
        let shown = self.host.borrow_mut().update_chooser(spec, None);
        if !shown {
            self.storyboard_ai.pick = None;
        }
        shown
    }

    /// The picker closed unchosen.
    pub(crate) fn dismiss_storyboard_picker(&mut self, id: u64) {
        if self.storyboard_ai.pick.as_ref().is_some_and(|p| p.id == id) {
            self.storyboard_ai.pick = None;
        }
    }

    /// A row of the picker was chosen: false when the open menu is the
    /// composer's, whose choice it is.
    pub(crate) fn storyboard_picked(&mut self, index: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.agent_menu_waiting() {
            self.storyboard_ai.pick = None;
            return false;
        }
        let Some(pick) = self.storyboard_ai.pick.as_ref() else { return false };
        let value = index.parse::<usize>().ok().and_then(|i| pick.values.get(i).cloned()).unwrap_or_default();
        let (harness, canvas) = (pick.harness, pick.canvas.upgrade());
        let (kind, rest) = value.split_once(':').unwrap_or((value.as_str(), ""));
        let Some(runtime) = self.builtins.runtime.clone() else { return true };
        let Some(canvas) = canvas else {
            self.storyboard_ai.pick = None;
            return true;
        };
        let doc = canvas.read(cx).board().read(cx).shared();
        match kind {
            "harness" => {
                if let Some(pick) = self.storyboard_ai.pick.as_mut() {
                    pick.harness = harness_named(rest);
                }
                self.refresh_storyboard_picker(cx);
            }
            "model" => {
                let models = runtime.agent_picker(harness).models;
                let Some(model) = models.iter().find(|m| m.id == rest) else { return true };
                let choice = model_choice(doc.model.as_ref(), harness, model, &chooser_name(&models, model));
                self.save_storyboard_model(&canvas, Some(choice), cx);
                if model.efforts.len() > 1 {
                    if let Some(pick) = self.storyboard_ai.pick.as_mut() {
                        pick.levels = Some(model.clone());
                    }
                    self.refresh_storyboard_picker(cx);
                } else {
                    self.storyboard_ai.pick = None;
                }
            }
            "effort" => {
                self.storyboard_ai.pick = None;
                if let Some(choice) = doc.model.clone() {
                    self.save_storyboard_model(&canvas, Some(ModelChoice { effort: Some(rest.to_owned()), ..choice }), cx);
                }
            }
            "image" => {
                self.storyboard_ai.pick = None;
                let choice = image_choice(doc.model.as_ref(), self.agent_harness(), rest);
                self.save_storyboard_model(&canvas, choice, cx);
            }
            other => {
                self.storyboard_ai.pick = None;
                match other {
                    "providers" | "account" => {
                        self.builtins.settings_page = Some(if other == "account" { "account" } else { "providers" }.into());
                        self.show_builtin("settings", window, cx);
                    }
                    "subscribe" => crate::cloud::subscribe_offered(cx),
                    "retry" => {
                        if let Some(accounts) = runtime.agent_accounts() {
                            accounts.refresh(harness);
                        }
                    }
                    "signInPage" => {
                        if let Some(Err(why)) = runtime.agent_accounts().map(|a| a.open_sign_in(harness)) {
                            canvas.update(cx, |c, cx| c.notice(why, cx));
                        }
                    }
                    _ => {}
                }
            }
        }
        true
    }

    /// Saves the board's AI (none: nothing chosen), one undo step; the bar
    /// names it at once.
    fn save_storyboard_model(&mut self, canvas: &Entity<Canvas>, choice: Option<ModelChoice>, cx: &mut Context<Self>) {
        let board = canvas.read(cx).board().clone();
        if board.read(cx).doc().model == choice {
            return;
        }
        let saved = board.update(cx, |b, cx| b.apply(&[Op::Model { model: choice }], Author::Person, None, cx));
        if let Err(e) = saved {
            canvas.update(cx, |c, cx| c.notice(format!("The storyboard’s AI couldn’t be saved: {e}"), cx));
        }
    }

    /// Reads the catalogue's image models off the main thread when they
    /// haven't been, failed, or were read a while ago (or `again`, after a
    /// sign-in, a list read before stays shown meanwhile); the canvases and
    /// an open picker hear of them as they arrive, and a redraw or an image
    /// waiting for them goes on.
    fn read_image_models(&mut self, again: bool, cx: &mut Context<Self>) {
        let fresh = match &self.storyboard_ai.images {
            Images::Reading => true,
            Images::Listed(_, at) => !again && at.elapsed() < IMAGES_KEPT,
            Images::Unread | Images::Failed(..) => false,
        };
        let Some(env) = self.builtins.runtime.as_ref().and_then(|r| r.agent_environment()) else { return };
        if fresh || self.storyboard_ai.rereading {
            return;
        }
        if matches!(self.storyboard_ai.images, Images::Listed(..)) {
            self.storyboard_ai.rereading = true;
        } else {
            self.storyboard_ai.images = Images::Reading;
            self.tell_image_makers(cx);
        }
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(imagegen::image_models(&env));
        });
        cx.spawn(async move |this, cx| {
            let Ok(read) = rx.recv().await else { return };
            let _ = this.update(cx, |v, cx| {
                v.storyboard_ai.rereading = false;
                v.storyboard_ai.images = match read {
                    Ok(models) => Images::Listed(models, Instant::now()),
                    Err(failure) => Images::Failed(failure.reason, Instant::now()),
                };
                v.tell_image_makers(cx);
                if v.storyboard_ai.pick.as_ref().is_some_and(|p| p.levels.is_none()) {
                    v.refresh_storyboard_picker(cx);
                }
                if let Some((canvas, asked)) = v.storyboard_ai.asked.take()
                    && let Some(canvas) = canvas.upgrade()
                {
                    match asked {
                        Asked::Redraw(frame) => v.redraw(&canvas, frame, cx),
                        Asked::Generate(at, prompt) => v.generate_image(&canvas, at, &prompt, cx),
                    }
                }
            });
        })
        .detach();
    }

    /// Whether the board's images can be made now. When they can't, the
    /// canvas opens the picker, which says why; while the image models are
    /// still read, `asked` waits for them.
    fn images_ready(&mut self, canvas: &Entity<Canvas>, asked: Asked, cx: &mut Context<Self>) -> bool {
        let Some(runtime) = self.builtins.runtime.clone() else { return false };
        let doc = canvas.read(cx).board().read(cx).shared();
        let makers = image_makers(&self.storyboard_ai.images, chatgpt_images(&runtime.agent_picker(Harness::Chatgpt)));
        match makers.maker(image_model(&doc).name()) {
            Maker::Ready(_) => true,
            Maker::Blocked(why) => {
                canvas.update(cx, |c, cx| c.choose_images(why, cx));
                false
            }
            Maker::Unknown => {
                self.storyboard_ai.asked = Some((canvas.downgrade(), asked));
                self.read_image_models(false, cx);
                false
            }
        }
    }

    // Redraw and Generate Image….

    /// Redraws frame `frame`: its picture, with its words, to the image model.
    fn redraw(&mut self, canvas: &Entity<Canvas>, frame: Id, cx: &mut Context<Self>) {
        if canvas.read(cx).is_working(frame) {
            return;
        }
        let doc = canvas.read(cx).board().read(cx).shared();
        let (Some(copy), Some(request)) = (ai::frame_copy(&doc, frame), redraw_request(&doc, frame)) else { return };
        let Some(env) = self.image_environment(canvas, cx) else { return };
        if !self.images_ready(canvas, Asked::Redraw(frame), cx) {
            return;
        }
        let Some(area) = doc.element(frame).map(pm_storyboard_view::geometry::element_rect) else { return };
        let content = pm_storyboard_view::geometry::content(&copy).unwrap_or(area);
        let scale = REDRAW_PIXELS / area.w.max(area.h).max(1.);
        let width = (content.w * scale).round().clamp(64., 4096.) as u32;
        let picture = crate::storyboard_store::picture(Arc::new(copy), width, cx);
        let work = Work { id: frame, place: None, area, prompt: String::new(), image: doc.fresh_id() };
        self.start_job(canvas, work, env, cx, move || {
            let view = picture
                .recv_timeout(PICTURE_WAIT)
                .map_err(|_| "The frame couldn’t be pictured in time. Try again.".to_owned())?
                .map_err(|e| format!("The frame couldn’t be pictured: {e}"))?;
            let png = crop(&view, &area)?;
            Ok(Request { images: vec![png], ..request })
        });
    }

    /// Generate Image…: an image of `prompt`, landing in the free place
    /// nearest `at`, which shimmers while it is made.
    fn generate_image(&mut self, canvas: &Entity<Canvas>, at: (f64, f64), prompt: &str, cx: &mut Context<Self>) {
        let doc = canvas.read(cx).board().read(cx).shared();
        let Some(env) = self.image_environment(canvas, cx) else { return };
        if !self.images_ready(canvas, Asked::Generate(at, prompt.to_owned()), cx) {
            return;
        }
        let image = doc.fresh_id();
        let place = canvas.read(cx).free_place(ai::landing(at, aspect(GENERATE_ASPECT)), cx);
        let request = Request {
            model: Some(image_model(&doc)),
            prompt: prompt.trim().to_owned(),
            aspect: Some(GENERATE_ASPECT.into()),
            ..Request::default()
        };
        let work = Work { id: image, place: Some(place), area: place, prompt: request.prompt.clone(), image };
        self.start_job(canvas, work, env, cx, move || Ok(request));
    }

    /// What agent runs use, to make images with; the canvas says when the
    /// AI isn't ready yet.
    fn image_environment(&self, canvas: &Entity<Canvas>, cx: &mut Context<Self>) -> Option<pm_agents::launch::Environment> {
        let env = self.builtins.runtime.as_ref().and_then(|r| r.agent_environment());
        if env.is_none() {
            canvas.update(cx, |c, cx| c.notice("Powermove Storyboard’s AI is still starting. Try again in a moment.".into(), cx));
        }
        env
    }

    /// Shows `work` in progress on the canvas and makes its image on a
    /// thread of its own: `ask` makes the request there (a redraw waits for
    /// its picture), the image is saved beside the board, and it lands when
    /// it is back.
    fn start_job(
        &mut self,
        canvas: &Entity<Canvas>,
        work: Work,
        env: pm_agents::launch::Environment,
        cx: &mut Context<Self>,
        ask: impl FnOnce() -> Result<Request, String> + Send + 'static,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        self.storyboard_ai.job_tokens += 1;
        let token = self.storyboard_ai.job_tokens;
        self.storyboard_ai.jobs.push(Job { canvas: canvas.entity_id(), work: work.id, stop: stop.clone(), token });
        let folder = canvas.read(cx).media_folder(cx);
        canvas.update(cx, |c, cx| c.start_working(work.id, work.place, &work.prompt, cx));
        let (tx, rx) = async_channel::bounded(1);
        let image = work.image;
        std::thread::spawn(move || {
            let made = ask().map_err(Err).and_then(|request| {
                let made = make(&env, request.clone(), &stop).map_err(Ok)?;
                let saved = save(&folder, image, made).map_err(Err)?;
                Ok((request.prompt, saved))
            });
            let _ = tx.send_blocking(made);
        });
        let canvas = canvas.downgrade();
        cx.spawn(async move |this, cx| {
            let Ok(made) = rx.recv().await else { return };
            let mut made = Some(made);
            let _ = this.update(cx, |v, cx| {
                if let Some(made) = made.take() {
                    v.landed(canvas, token, work, made, cx);
                }
            });
            // Its window closed meanwhile: the image it made goes too.
            if let Some(Ok((_, saved))) = made {
                let _ = std::fs::remove_file(&saved.path);
            }
        })
        .detach();
    }

    /// `work` came back (as job `token`): its image lands, or the canvas says
    /// why not. One that was stopped, or whose board closed, lands nothing,
    /// leaves the canvas as it is (a newer try may be showing there) and
    /// takes the image it made with it.
    fn landed(
        &mut self,
        canvas: WeakEntity<Canvas>,
        token: u64,
        work: Work,
        made: Result<(String, Saved), Result<Failure, String>>,
        cx: &mut Context<Self>,
    ) {
        let job = self
            .storyboard_ai
            .jobs
            .iter()
            .position(|j| j.token == token)
            .map(|i| self.storyboard_ai.jobs.remove(i));
        let stopped = job.is_none_or(|j| j.stop.load(Ordering::Acquire));
        let Some(canvas) = canvas.upgrade().filter(|_| !stopped) else {
            if let Ok((_, saved)) = made {
                let _ = std::fs::remove_file(&saved.path);
            }
            return;
        };
        match made {
            Ok((prompt, saved)) => {
                let doc = canvas.read(cx).board().read(cx).shared();
                let id = if doc.element(work.image).is_some() { doc.fresh_id() } else { work.image };
                let from = work.place.is_none().then_some(work.id);
                let generated = generated(&prompt, &saved.made.model, from);
                let mut media = Media::new(saved.path.to_string_lossy());
                media.width = Some(saved.width);
                media.height = Some(saved.height);
                media.size = Some(saved.bytes);
                match doc.element(work.id).filter(|e| e.is_frame() && work.place.is_none()) {
                    Some(frame) => {
                        let ops = ai::redraw_ops(frame, id, media, generated);
                        canvas.update(cx, |c, cx| {
                            c.stop_working(work.id, None, cx);
                            c.land(ops, cx);
                        });
                    }
                    // A redraw whose frame went meanwhile lands where the
                    // frame was, in no frame.
                    None if work.place.is_none() => {
                        let ops = ai::generated_ops(&work.area, id, media, generated);
                        canvas.update(cx, |c, cx| {
                            c.stop_working(work.id, None, cx);
                            c.land(ops, cx);
                        });
                    }
                    // A made image: in its place, or the free place nearest
                    // it when something came there meanwhile.
                    None => canvas.update(cx, |c, cx| {
                        c.stop_working(work.id, None, cx);
                        let place = c.free_place(work.area, cx);
                        c.place_made(ai::generated_ops(&place, id, media, generated), cx);
                    }),
                }
            }
            Err(Ok(failure)) if failure.code == Code::Cancelled => canvas.update(cx, |c, cx| c.stop_working(work.id, None, cx)),
            Err(failure) => {
                let reason = failure.map_or_else(|why| why, |f| f.reason);
                self.errors.borrow_mut().push("Storyboard", &reason);
                canvas.update(cx, |c, cx| c.stop_working(work.id, Some(reason), cx));
            }
        }
    }

    /// A storyboard's page closed: what its AI was making stops, and nothing
    /// it made lands.
    pub(crate) fn stop_storyboard_jobs(&mut self, canvas: EntityId) {
        for job in self.storyboard_ai.jobs.iter().filter(|j| j.canvas == canvas) {
            job.stop.store(true, Ordering::Release);
        }
    }

    /// Stops the redraw of `work` or the image being made: the canvas lets
    /// go of it at once, and what comes back after is dropped.
    fn stop_ai(&mut self, canvas: &Entity<Canvas>, work: Id, cx: &mut Context<Self>) {
        for job in self.storyboard_ai.jobs.iter().filter(|j| j.canvas == canvas.entity_id() && j.work == work) {
            job.stop.store(true, Ordering::Release);
        }
        canvas.update(cx, |c, cx| c.stop_working(work, None, cx));
    }
}

// What the picker lists.

/// The picker's rows for one harness (`ChooserSpec`'s request) and each
/// row's value: the harnesses' rail, the board's Project Agent (the models
/// the harness runs, under its account, or how it stands and what to do),
/// then its Images, whatever the agent's state.
pub(crate) fn picker_rows(f: &Facts<'_>) -> (Value, Vec<String>) {
    let mut rows: Vec<Value> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    let mut row = |rows: &mut Vec<Value>, value: String, mut r: Value| {
        if r.get("value").is_none() {
            r["value"] = json!(value);
        }
        rows.push(r);
        values.push(value);
    };
    for (h, label) in HARNESSES {
        row(&mut rows, format!("harness:{}", h.name()), json!({"kind": "harness", "label": label, "checked": h == f.harness, "icon": format!("provider.{}", harness_mark(h)), "stays": true}));
    }
    let p = f.picker;
    let standing = agent_standing(f);
    let listed = standing.is_none();
    match standing {
        // Nothing to choose yet: how the agent stands, under a greyed
        // heading, and the one thing to do about it.
        Some((status, action)) => {
            row(&mut rows, String::new(), json!({"kind": "heading", "label": AGENT, "detail": status, "icon": format!("provider.{}", harness_mark(f.harness)), "disabled": true}));
            if let Some((label, value)) = action {
                row(&mut rows, value.into(), json!({"kind": "model", "label": label}));
            }
        }
        None => {
            let chosen = f.chosen.filter(|c| c.provider.name() == f.harness.name() && !c.model.is_empty()).map(|c| c.model.as_str());
            let shown = chosen.or(f.shown).or(p.models.first().map(|m| m.id.as_str()));
            let mut groups: Vec<(String, Vec<&Model>)> = Vec::new();
            for m in &p.models {
                let heading = account_heading(f.harness, &m.id, p.api_key);
                match groups.iter_mut().find(|(h, _)| *h == heading) {
                    Some((_, list)) => list.push(m),
                    None => groups.push((heading, vec![m])),
                }
            }
            groups.sort_by_key(|(h, _)| HEADINGS.iter().position(|x| *x == h.as_str()).unwrap_or(HEADINGS.len()));
            for (account, models) in groups {
                let icon = heading_icon(&account);
                row(&mut rows, String::new(), json!({"kind": "heading", "label": AGENT, "detail": account, "icon": icon}));
                for m in models {
                    let icon = if f.harness == Harness::Aero { aero_mark(&m.id) } else { harness_mark(f.harness) };
                    row(&mut rows, format!("model:{}", m.id), json!({"kind": "model", "label": chooser_name(&p.models, m), "checked": Some(m.id.as_str()) == shown, "icon": format!("provider.{icon}"), "stays": m.efforts.len() > 1}));
                }
            }
        }
    }
    let (images, values_) = image_rows(f.images, f.chatgpt.as_deref(), f.chosen.map_or(pm_storyboard::DEFAULT_IMAGE_MODEL, |c| c.image_model()));
    for (r, v) in images.into_iter().zip(values_) {
        row(&mut rows, v, r);
    }
    row(&mut rows, "providers:".into(), json!({"kind": "add", "label": "Providers…"}));
    let mut request = json!({"picker": "chooser", "placeholder": "Search models", "options": rows});
    if f.harness == Harness::Aero && listed && !p.usage.is_empty() {
        request["usage"] = json!(p.usage.iter().map(|(l, v)| json!([l, v])).collect::<Vec<_>>());
    }
    (request, values)
}

/// The heading over the board's agent choices.
const AGENT: &str = "Project Agent";

fn agent_button(harness: Harness, picker: &AgentPicker, selected: Option<&str>) -> AgentModel {
    let name = provider_name(harness);
    if picker.needs_plan {
        return AgentModel::Choose("Subscribe to Aerolite to use Aero as the project agent.".into());
    }
    if picker.connection != "connected" {
        return AgentModel::Choose(match picker.connection {
            "waiting" => format!("Finish signing in to {name} in your browser."),
            "checking" => format!("Checking your {name} connection."),
            _ if picker.signed_out && harness == Harness::Aero => "Sign in to Powermove to use Aero as the project agent.".into(),
            _ if picker.signed_out => format!("Connect {name} in Settings › Providers to use it as the project agent."),
            _ if !picker.reason.is_empty() => picker.reason.clone(),
            _ => format!("Connect {name} or choose another provider for the project agent."),
        });
    }
    let model = match selected {
        Some(id) => picker.models.iter().find(|model| model.id == id),
        None => default_model(&picker.models),
    };
    match model {
        Some(model) => AgentModel::Ready(chooser_name(&picker.models, model)),
        None if picker.finding_models => AgentModel::Choose(format!("Finding models for {name}.")),
        None => AgentModel::Choose(format!("Choose an available {name} model or another provider.")),
    }
}

/// How the harness stands when it has no models to choose from (none when
/// it has): a few words for the Project Agent heading, and the one thing
/// to do about it, as its row's label and value (none while it is only
/// being checked or its models found).
fn agent_standing(f: &Facts<'_>) -> Option<(String, Option<(&'static str, &'static str)>)> {
    let p = f.picker;
    let name = provider_name(f.harness);
    if p.needs_plan {
        return Some(("Subscribe to Aerolite".into(), Some(("Subscribe…", "subscribe:"))));
    }
    let waiting = p.connection == "waiting";
    let signed_out = waiting || (p.connection == "unavailable" && p.signed_out);
    let fault = !signed_out && p.connection == "unavailable";
    if !(signed_out || fault || p.models.is_empty()) {
        return None;
    }
    let sign_in = if f.harness == Harness::Aero { ("Sign In to Powermove…", "providers:") } else { ("Connect a provider…", "providers:") };
    Some(if fault {
        (format!("{} couldn’t start", harness_name(f.harness)), Some(("Try Again", "retry:")))
    } else if waiting {
        ("Waiting for your browser sign-in".into(), Some(if p.sign_in_page { ("Open Sign-In Page", "signInPage:") } else { sign_in }))
    } else if p.connection == "checking" {
        (format!("Checking your {name} sign-in…"), None)
    } else if p.finding_models && !signed_out {
        ("Finding models…".into(), None)
    } else {
        (format!("Sign in to {}", if f.harness == Harness::Aero { "Powermove" } else { name }), Some(sign_in))
    })
}

/// The Images section: the image models that can run, under the account
/// that makes them (Powermove's catalogue, then a ChatGPT sign-in), then
/// the ones that can't, greyed, with one faint reason under each group.
fn image_rows(images: &Images, chatgpt: Option<&str>, chosen: &str) -> (Vec<Value>, Vec<String>) {
    let mut ready: Vec<(String, String, &str)> = Vec::new();
    let mut held: Vec<(String, Vec<(String, String, &str)>)> = Vec::new();
    let mut hold = |reason: String, entry: Option<(String, String, &'static str)>| {
        match held.iter_mut().find(|(r, _)| *r == reason) {
            Some((_, list)) => list.extend(entry),
            None => held.push((reason, entry.into_iter().collect())),
        }
    };
    match images {
        Images::Listed(models, _) => {
            for m in models {
                let entry = (m.id.clone(), m.name.clone(), image_mark(m.provider.as_deref()));
                match (m.available, &m.reason) {
                    (true, _) => ready.push(entry),
                    (false, reason) => hold(reason.clone().unwrap_or_else(|| "This model isn’t available right now.".into()), Some(entry)),
                }
            }
        }
        Images::Unread | Images::Reading => hold("Finding image models…".into(), Some(aero_row())),
        Images::Failed(reason, _) => hold(reason.clone(), Some(aero_row())),
    }
    let chatgpt_row = (imagegen::CHATGPT.to_owned(), "ChatGPT".to_owned(), "chatgpt");
    let mut signed_in = Vec::new();
    match chatgpt {
        None => signed_in.push(chatgpt_row),
        Some(reason) => hold(reason.to_owned(), Some(chatgpt_row)),
    }
    let (mut rows, mut values) = (Vec::new(), Vec::new());
    if ready.is_empty() && signed_in.is_empty() {
        rows.push(json!({"kind": "heading", "label": "Images", "icon": "photo", "disabled": true}));
        values.push(String::new());
    }
    for (account, models) in [("Powermove", ready), ("ChatGPT", signed_in)] {
        if models.is_empty() {
            continue;
        }
        rows.push(json!({"kind": "heading", "label": "Images", "detail": account, "icon": heading_icon(account)}));
        values.push(String::new());
        for (id, name, mark) in models {
            rows.push(json!({"kind": "model", "label": name, "checked": id == chosen, "icon": format!("provider.{mark}")}));
            values.push(format!("image:{id}"));
        }
    }
    // A reason over nothing stands alone; under models it can't run, it
    // stands below them, each row first with its hint under it.
    for (reason, entries) in held {
        let lone = entries.is_empty();
        for (n, (id, name, mark)) in entries.into_iter().enumerate() {
            rows.push(json!({"kind": "model", "label": name, "checked": !id.is_empty() && id == chosen, "disabled": true, "group": n == 0, "icon": format!("provider.{mark}")}));
            values.push(if id.is_empty() { String::new() } else { format!("image:{id}") });
        }
        rows.push(json!({"kind": "heading", "label": reason, "disabled": true, "hint": !lone}));
        values.push(String::new());
    }
    (rows, values)
}

/// Powermove's own image models while their catalogue can't be read: one
/// row, so its reason stands under it as ChatGPT's does.
fn aero_row() -> (String, String, &'static str) {
    (String::new(), "Aero".to_owned(), "powermove")
}

/// Why ChatGPT can't make images now, or none when it can: on a ChatGPT
/// sign-in only, never an API key.
fn chatgpt_images(p: &AgentPicker) -> Option<String> {
    if p.connection != "connected" {
        Some("Sign in to ChatGPT in Settings › Providers".into())
    } else if p.api_key {
        Some("ChatGPT images need a ChatGPT sign-in".into())
    } else {
        None
    }
}

/// A model's reasoning levels (the composer's reasoning menu), the one in
/// use ticked.
fn levels(model: &Model, chosen: Option<&ModelChoice>) -> (Value, Vec<String>) {
    let now = effort_for(model, chosen.and_then(|c| c.effort.as_deref()));
    let options: Vec<Value> = model
        .efforts
        .iter()
        .map(|e| json!({"kind": "effort", "label": effort_label(e), "value": format!("effort:{e}"), "checked": Some(e.as_str()) == now.as_deref()}))
        .collect();
    let values = model.efforts.iter().map(|e| format!("effort:{e}")).collect();
    (json!({"picker": "chooser", "menu": "effort", "placeholder": "", "options": options}), values)
}

/// The level a model runs at: `wanted` when it offers it, else its default,
/// else its first (none for a model without levels).
fn effort_for(model: &Model, wanted: Option<&str>) -> Option<String> {
    let offers = |e: &str| model.efforts.iter().any(|x| x == e);
    wanted
        .filter(|e| offers(e))
        .or(model.default_effort.as_deref().filter(|e| offers(e)))
        .or(model.efforts.first().map(String::as_str))
        .map(str::to_owned)
}

/// The board's AI after `model` of `harness` is chosen: its level kept
/// when the model offers it, and its image model kept.
pub(crate) fn model_choice(chosen: Option<&ModelChoice>, harness: Harness, model: &Model, label: &str) -> ModelChoice {
    let mut choice = chosen.cloned().unwrap_or_else(|| ModelChoice {
        provider: Provider::Aero,
        model: String::new(),
        label: None,
        effort: None,
        image: None,
        extra: Default::default(),
    });
    choice.provider = provider_of(harness);
    choice.model = model.id.clone();
    choice.label = Some(label.to_owned());
    choice.effort = effort_for(model, chosen.and_then(|c| c.effort.as_deref()));
    choice
}

/// The board's AI after image model `image` is chosen, its Project Agent
/// as it was: a board that chose none keeps none (an empty model, on
/// `harness`, the agent setting's), so its agent still follows that
/// setting. None when that leaves nothing chosen.
pub(crate) fn image_choice(chosen: Option<&ModelChoice>, harness: Harness, image: &str) -> Option<ModelChoice> {
    let image = (image != pm_storyboard::DEFAULT_IMAGE_MODEL).then(|| image.to_owned());
    let choice = match chosen {
        Some(c) => ModelChoice { image, ..c.clone() },
        None => ModelChoice {
            provider: provider_of(harness),
            model: String::new(),
            label: None,
            effort: None,
            image,
            extra: Default::default(),
        },
    };
    (!choice.model.is_empty() || choice.image.is_some()).then_some(choice)
}

/// What can make a board's images, for its canvas to name before a redraw
/// or Generate Image… spends anything: the catalogue's image models as far
/// as they have been read, and ChatGPT's (`chatgpt`: why it can't now),
/// each with why it can't make one now.
fn image_makers(images: &Images, chatgpt: Option<String>) -> ImageMakers {
    let mut makers = ImageMakers::default();
    match images {
        Images::Listed(models, _) => {
            makers.read = true;
            makers.models.extend(models.iter().map(|m| ImageMaker {
                id: m.id.clone(),
                name: m.name.clone(),
                unavailable: (!m.available).then(|| m.reason.clone().unwrap_or_else(|| "This model isn’t available right now.".into())),
            }));
        }
        Images::Failed(reason, _) => {
            makers.read = true;
            makers.unlisted = Some(reason.clone());
        }
        Images::Unread | Images::Reading => {}
    }
    makers.models.push(ImageMaker { id: imagegen::CHATGPT.into(), name: "ChatGPT".into(), unavailable: chatgpt });
    makers
}

/// The image model a board makes images with.
fn image_model(doc: &Document) -> imagegen::Model {
    imagegen::Model::named(doc.model.as_ref().map_or(pm_storyboard::DEFAULT_IMAGE_MODEL, |m| m.image_model()))
}

/// The request that redraws `frame` (its picture is added when painted):
/// the board's image model, the frame's prompt and its nearest aspect.
pub(crate) fn redraw_request(doc: &Document, frame: Id) -> Option<Request> {
    let f = doc.element(frame).filter(|e| e.is_frame())?;
    Some(Request {
        model: Some(image_model(doc)),
        prompt: ai::redraw_prompt(doc, frame)?,
        aspect: Some(imagegen::nearest_aspect(f.w, f.h).to_owned()),
        ..Request::default()
    })
}

/// How a made image remembers it was made.
pub(crate) fn generated(prompt: &str, model: &str, from: Option<Id>) -> Generated {
    Generated {
        prompt: prompt.to_owned(),
        model: model.to_owned(),
        provider: if model == imagegen::CHATGPT { Provider::Chatgpt } else { Provider::Aero },
        from,
        at: pm_storyboard::time::now(),
        extra: Default::default(),
    }
}

/// `aspect` (`16:9`) as width and height.
fn aspect(aspect: &str) -> (f64, f64) {
    let (w, h) = aspect.split_once(':').unwrap_or(("1", "1"));
    (w.parse().unwrap_or(1.), h.parse().unwrap_or(1.))
}

// Off the main thread.

/// Makes the image, collecting it again with its request id while
/// Powermove is still making it or took too long to answer (the same
/// request and id are answered with that image, never paid for twice).
fn make(env: &pm_agents::launch::Environment, mut request: Request, stop: &AtomicBool) -> Result<Made, Failure> {
    let mut collects = 0;
    loop {
        match imagegen::generate(env, &request, stop) {
            Err(failure)
                if collects < COLLECTS
                    && failure.id.is_some()
                    && matches!(failure.code, Code::DuplicateRequest | Code::Timeout) =>
            {
                collects += 1;
                let until = Instant::now() + failure.retry_after.unwrap_or(COLLECT_AFTER).min(COLLECT_AFTER);
                while Instant::now() < until {
                    if stop.load(Ordering::Acquire) {
                        return Err(failure);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                request.id = failure.id;
            }
            other => return other,
        }
    }
}

/// The part of a board's picture `view` that `area` (canvas units)
/// covers, as a PNG.
fn crop(view: &pm_mcp::storyboard::View, area: &Rect) -> Result<Vec<u8>, String> {
    let [bx, by, bw, bh] = view.bounds;
    let (sx, sy) = (f64::from(view.width) / bw.max(1e-9), f64::from(view.height) / bh.max(1e-9));
    let x0 = ((area.x - bx) * sx).floor().clamp(0., f64::from(view.width)) as u32;
    let y0 = ((area.y - by) * sy).floor().clamp(0., f64::from(view.height)) as u32;
    let x1 = ((area.right() - bx) * sx).ceil().clamp(0., f64::from(view.width)) as u32;
    let y1 = ((area.bottom() - by) * sy).ceil().clamp(0., f64::from(view.height)) as u32;
    if x1 <= x0 || y1 <= y0 {
        return Err("The frame couldn’t be pictured.".into());
    }
    let picture = image::load_from_memory(&view.png).map_err(|e| format!("The frame’s picture couldn’t be read: {e}"))?;
    let frame = picture.crop_imm(x0, y0, x1 - x0, y1 - y0);
    let mut png = Vec::new();
    frame
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("The frame’s picture couldn’t be written: {e}"))?;
    Ok(png)
}

/// Saves the first image of `made` in `folder` as "Generated `id`".
fn save(folder: &Path, id: Id, mut made: Made) -> Result<Saved, String> {
    if made.images.is_empty() {
        return Err("The image model sent no image. Try again.".into());
    }
    let image = made.images.remove(0);
    let ext = match image.mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    };
    let path = folder.join(format!("Generated {id}.{ext}"));
    std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::write(&path, &image.bytes))
        .map_err(|e| format!("The image couldn’t be saved beside the storyboard: {e}"))?;
    Ok(Saved { path, width: image.width, height: image.height, bytes: image.bytes.len() as u64, made })
}

// Names and marks, as the composer shows them.

fn harness_named(name: &str) -> Harness {
    match name {
        "chatgpt" => Harness::Chatgpt,
        "claude" => Harness::Claude,
        _ => Harness::Aero,
    }
}

fn provider_of(harness: Harness) -> Provider {
    match harness {
        Harness::Chatgpt => Provider::Chatgpt,
        Harness::Claude => Provider::Claude,
        _ => Provider::Aero,
    }
}

fn harness_name(harness: Harness) -> &'static str {
    HARNESSES.iter().find(|(h, _)| *h == harness).map_or("Aero", |(_, n)| n)
}

/// The account a harness runs on, in its sign-in copy.
fn provider_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Aero => "Aero",
        Harness::Claude => "Claude",
        _ => "ChatGPT",
    }
}

fn harness_mark(harness: Harness) -> &'static str {
    match harness {
        Harness::Aero => "powermove",
        Harness::Chatgpt => "chatgpt",
        _ => "claude",
    }
}

/// An Aero catalogue model's mark, from its provider (`pm/<provider>/…`).
fn aero_mark(model: &str) -> &'static str {
    match model.strip_prefix("pm/").and_then(|m| m.split('/').next()) {
        Some("anthropic") => "claude",
        Some("openai") => "chatgpt",
        _ => "compatible",
    }
}

/// An image model's mark, from who runs it.
fn image_mark(provider: Option<&str>) -> &'static str {
    match provider {
        Some("openai") => "chatgpt",
        Some("anthropic") => "claude",
        _ => "compatible",
    }
}

fn account_heading(harness: Harness, model: &str, api_key: bool) -> String {
    match harness {
        Harness::Chatgpt if api_key => "OpenAI API key".into(),
        Harness::Chatgpt => "ChatGPT".into(),
        Harness::Claude => "Claude".into(),
        _ if model == FAKE_MODEL => "Development".into(),
        _ => "Powermove".into(),
    }
}

fn heading_icon(heading: &str) -> &'static str {
    match heading {
        "ChatGPT" | "OpenAI API key" => "provider.chatgpt",
        "Claude" | "Anthropic API key" => "provider.claude",
        "Powermove" => "provider.powermove",
        _ => "provider.compatible",
    }
}

/// The model a harness runs when none is chosen: its default, else its first.
fn default_model(models: &[Model]) -> Option<&Model> {
    models.iter().find(|m| m.default).or(models.first())
}

/// How the picker names a model: its label without a context note ("Opus
/// 5.5 (1M context)" → "Opus 5.5"), keeping a short one ("Opus 5.5 (1M)")
/// when another model shares the name.
fn chooser_name(models: &[Model], model: &Model) -> String {
    let (base, context) = split_context(&model.label);
    let shared = models.iter().any(|o| o.id != model.id && split_context(&o.label).0 == base);
    match context {
        Some(context) if shared => format!("{base} ({context})"),
        _ => base,
    }
}

fn split_context(label: &str) -> (String, Option<String>) {
    if let Some(open) = label.find('(')
        && let Some(close) = label[open..].find(')')
    {
        let inside = &label[open + 1..open + close];
        if let Some(at) = inside.to_lowercase().find("context") {
            let base = format!("{}{}", label[..open].trim_end(), &label[open + close + 1..]);
            let note = inside[..at].trim();
            return (base.trim().to_owned(), (!note.is_empty()).then(|| note.to_owned()));
        }
    }
    (label.to_owned(), None)
}

/// A reasoning level as the composer names it.
fn effort_label(effort: &str) -> String {
    match effort {
        "none" => "None".into(),
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra high".into(),
        "max" => "Max".into(),
        "ultra" => "Ultra".into(),
        other => {
            let mut chars = other.chars();
            chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use pm_storyboard::{Element, Frame, Kind, Note};

    fn model(id: &str, label: &str, efforts: &[&str], default: bool) -> Model {
        Model {
            id: id.into(),
            label: label.into(),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default,
            aliases: vec![],
            default_effort: efforts.get(1).map(|e| (*e).to_owned()),
        }
    }

    fn aero() -> AgentPicker {
        AgentPicker {
            connection: "connected",
            models: vec![
                model("pm/openai/gpt-6.3-astra", "GPT-6.3 Astra", &["low", "medium", "high"], true),
                model("pm/anthropic/claude-opus-5-5", "Claude Opus 5.5 (1M context)", &[], false),
            ],
            usage: vec![("Credits".into(), "4,200 left".into())],
            ..AgentPicker::default()
        }
    }

    #[test]
    fn the_model_button_names_a_model_only_when_it_can_connect() {
        let selected = Some("pm/anthropic/claude-opus-5-5");
        let mut picker = aero();
        picker.connection = "unavailable";
        picker.signed_out = true;
        assert_eq!(
            agent_button(Harness::Aero, &picker, selected),
            AgentModel::Choose("Sign in to Powermove to use Aero as the project agent.".into()),
        );
        picker.connection = "connected";
        picker.signed_out = false;
        assert_eq!(agent_button(Harness::Aero, &picker, selected), AgentModel::Ready("Claude Opus 5.5".into()));
        assert_eq!(agent_button(Harness::Aero, &picker, None), AgentModel::Ready("GPT-6.3 Astra".into()));
        assert!(matches!(agent_button(Harness::Aero, &picker, Some("unlisted")), AgentModel::Choose(_)));
        picker.needs_plan = true;
        assert!(matches!(agent_button(Harness::Aero, &picker, selected), AgentModel::Choose(_)));
    }

    fn image(id: &str, name: &str, provider: &str, reason: Option<&str>) -> ImageModel {
        ImageModel {
            id: id.into(),
            name: name.into(),
            default: false,
            provider: Some(provider.into()),
            available: reason.is_none(),
            reason: reason.map(str::to_owned),
            credits_per_image: None,
        }
    }

    fn catalogue() -> Images {
        let keys = "Nano Banana isn’t set up on Powermove yet.";
        Images::Listed(
            vec![
                image("gpt-image-2.6-sunburst", "GPT Image 2.6 Sunburst", "openai", None),
                image("gpt-image-2.6-flare", "GPT Image 2.6 Flare", "openai", None),
                image("nano-banana-pro", "Nano Banana Pro", "google", Some(keys)),
                image("nano-banana-3", "Nano Banana 3", "google", Some(keys)),
            ],
            Instant::now(),
        )
    }

    /// Each row as (kind, label as the chooser shows it, checked,
    /// greyed, value).
    fn rows(f: &Facts<'_>) -> Vec<(String, String, bool, bool, String)> {
        let (request, values) = picker_rows(f);
        let options = request["options"].as_array().unwrap();
        assert_eq!(options.len(), values.len());
        options
            .iter()
            .zip(values)
            .map(|(o, v)| {
                let text = |k: &str| o[k].as_str().unwrap_or_default().to_owned();
                let shown = if text("detail").is_empty() { text("label") } else { format!("{} · {}", text("label"), text("detail")) };
                (text("kind"), shown, o["checked"] == true, o["disabled"] == true, v)
            })
            .collect()
    }

    #[test]
    fn the_storyboard_picker_lists_the_harness_models_then_images_with_unavailable_ones_greyed_by_reason() {
        let picker = aero();
        let images = catalogue();
        let chosen = ModelChoice {
            provider: Provider::Aero,
            model: "pm/openai/gpt-6.3-astra".into(),
            label: Some("GPT-6.3 Astra".into()),
            effort: Some("high".into()),
            image: Some("gpt-image-2.6-flare".into()),
            extra: Default::default(),
        };
        let facts = Facts { harness: Harness::Aero, picker: &picker, shown: None, chosen: Some(&chosen), images: &images, chatgpt: chatgpt_images(&AgentPicker::default()) };
        let listed = rows(&facts);
        let labels: Vec<&str> = listed.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Aero", "Claude Code", "Codex",
                "Project Agent · Powermove", "GPT-6.3 Astra", "Claude Opus 5.5",
                "Images · Powermove", "GPT Image 2.6 Sunburst", "GPT Image 2.6 Flare",
                "Nano Banana Pro", "Nano Banana 3", "Nano Banana isn’t set up on Powermove yet.",
                "ChatGPT", "Sign in to ChatGPT in Settings › Providers",
                "Providers…",
            ]
        );
        let row = |label: &str| listed.iter().find(|r| r.1 == label).unwrap();
        assert!(row("Aero").2 && !row("Codex").2, "the board's harness is chosen");
        assert!(row("GPT-6.3 Astra").2 && !row("Claude Opus 5.5").2);
        assert_eq!(row("GPT-6.3 Astra").4, "model:pm/openai/gpt-6.3-astra");
        assert!(row("GPT Image 2.6 Flare").2 && !row("GPT Image 2.6 Sunburst").2, "the board's image model is ticked");
        assert_eq!(row("GPT Image 2.6 Flare").4, "image:gpt-image-2.6-flare");
        assert!(!row("Images · Powermove").3, "Images heads models that run, by the account that makes them");
        for greyed in ["Nano Banana isn’t set up on Powermove yet.", "Nano Banana Pro", "Nano Banana 3", "ChatGPT"] {
            assert!(row(greyed).3, "{greyed} is greyed");
        }
        let signed_in = AgentPicker { connection: "connected", ..AgentPicker::default() };
        assert_eq!(chatgpt_images(&signed_in), None, "a ChatGPT sign-in makes images");
        let key = AgentPicker { api_key: true, ..signed_in };
        assert_eq!(chatgpt_images(&key).as_deref(), Some("ChatGPT images need a ChatGPT sign-in"));
        assert_eq!(row("Providers…").4, "providers:");
        let (request, _) = picker_rows(&facts);
        assert_eq!(request["usage"][0][1], "4,200 left", "Aero's usage monitor");
        assert_eq!(request["options"][4]["stays"], true, "a model with levels keeps the picker for them");
        assert_eq!(request["options"][5]["stays"], false);
        assert_eq!(request["options"][4]["icon"], "provider.chatgpt");
        assert_eq!(request["options"][5]["icon"], "provider.claude");
    }

    #[test]
    fn a_signed_out_harness_leads_to_settings_and_its_images_still_show() {
        let picker = AgentPicker { connection: "unavailable", signed_out: true, ..AgentPicker::default() };
        let images = catalogue();
        let facts = Facts { harness: Harness::Claude, picker: &picker, shown: None, chosen: None, images: &images, chatgpt: None };
        let listed = rows(&facts);
        assert_eq!((listed[3].1.as_str(), listed[3].3), ("Project Agent · Sign in to Claude", true), "the agent greyed, saying why");
        assert_eq!((listed[4].1.as_str(), listed[4].4.as_str()), ("Connect a provider…", "providers:"));
        assert!(listed[1].2, "the card is Claude Code's");
        let labels: Vec<&str> = listed[5..].iter().map(|r| r.1.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Images · Powermove", "GPT Image 2.6 Sunburst", "GPT Image 2.6 Flare",
                "Images · ChatGPT", "ChatGPT",
                "Nano Banana Pro", "Nano Banana 3", "Nano Banana isn’t set up on Powermove yet.",
                "Providers…",
            ],
            "the images the person has, whatever the agent's state"
        );
        assert!(listed[6].2, "the board's image model (the default) is ticked");
        let powermove = AgentPicker { connection: "unavailable", signed_out: true, ..AgentPicker::default() };
        let facts = Facts { harness: Harness::Aero, picker: &powermove, shown: None, chosen: None, images: &images, chatgpt: None };
        let listed = rows(&facts);
        assert_eq!(listed[3].1, "Project Agent · Sign in to Powermove");
        assert_eq!(listed[4].1, "Sign In to Powermove…");
        let plan = AgentPicker { connection: "unavailable", needs_plan: true, ..AgentPicker::default() };
        let facts = Facts { harness: Harness::Aero, picker: &plan, shown: None, chosen: None, images: &images, chatgpt: None };
        let listed = rows(&facts);
        assert_eq!((listed[3].1.as_str(), listed[4].4.as_str()), ("Project Agent · Subscribe to Aerolite", "subscribe:"));
        assert!(listed.iter().any(|r| r.4 == "image:gpt-image-2.6-sunburst"));
        let reading = Images::Reading;
        let picker = aero();
        let facts = Facts { harness: Harness::Aero, picker: &picker, shown: None, chosen: None, images: &reading, chatgpt: None };
        let listed = rows(&facts);
        let at = listed.iter().position(|r| r.1 == "Images · ChatGPT").unwrap();
        assert!(!listed[at].3);
        assert_eq!((listed[at + 1].1.as_str(), listed[at + 1].2), ("ChatGPT", false));
        assert!(listed.iter().any(|r| r.1 == "Finding image models…" && r.3));
        let finding = listed.iter().position(|r| r.1 == "Finding image models…").unwrap();
        assert_eq!((listed[finding - 1].1.as_str(), listed[finding - 1].4.as_str()), ("Aero", ""), "Aero stands first with its reason under it, as ChatGPT does");
        let none = AgentPicker { connection: "connected", models: vec![], finding_models: true, ..AgentPicker::default() };
        let facts = Facts { harness: Harness::Chatgpt, picker: &none, shown: None, chosen: None, images: &reading, chatgpt: Some("Sign in to ChatGPT in Settings › Providers".into()) };
        let listed = rows(&facts);
        assert_eq!(listed[3].1, "Project Agent · Finding models…");
        assert_eq!((listed[4].1.as_str(), listed[4].3), ("Images", true), "nothing to do but wait, and no image model can run");
    }

    #[test]
    fn the_canvas_hears_who_makes_its_images_before_it_asks() {
        let chatgpt = Some("Sign in to ChatGPT in Settings › Providers".to_owned());
        let unread = image_makers(&Images::Reading, chatgpt.clone());
        assert_eq!(unread.maker(pm_storyboard::DEFAULT_IMAGE_MODEL), Maker::Unknown, "not known until the catalogue is read");
        assert_eq!(unread.maker("chatgpt"), Maker::Blocked("Sign in to ChatGPT in Settings › Providers".into()));
        let listed = image_makers(&catalogue(), None);
        assert_eq!(listed.maker("gpt-image-2.6-sunburst"), Maker::Ready("GPT Image 2.6 Sunburst".into()));
        assert_eq!(listed.maker("chatgpt"), Maker::Ready("ChatGPT".into()));
        assert_eq!(listed.maker("nano-banana-pro"), Maker::Blocked("Nano Banana isn’t set up on Powermove yet.".into()));
        assert!(matches!(listed.maker("retired-model"), Maker::Blocked(_)), "one the catalogue no longer lists can't");
        let failed = image_makers(&Images::Failed("Powermove couldn’t list its image models.".into(), Instant::now()), None);
        assert_eq!(failed.maker("gpt-image-2.6-flare"), Maker::Blocked("Powermove couldn’t list its image models.".into()));
        assert_eq!(failed.maker("chatgpt"), Maker::Ready("ChatGPT".into()), "ChatGPT's images need no catalogue");
        for (images, chatgpt, id) in [
            (Images::Reading, Some("Sign in to ChatGPT in Settings › Providers"), "chatgpt"),
            (catalogue(), None, "nano-banana-pro"),
            (Images::Failed("Powermove couldn’t list its image models.".into(), Instant::now()), None, "gpt-image-2.6-flare"),
        ] {
            let makers = image_makers(&images, chatgpt.map(str::to_owned));
            let Maker::Blocked(why) = makers.maker(id) else { panic!("{id} can't make images") };
            assert!(makers.says(&why), "the picker says why, so the canvas needn't: {why}");
            let rows = image_rows(&images, chatgpt, id).0;
            let at = rows.iter().position(|r| r["kind"] == "heading" && r["label"] == why.as_str());
            let at = at.unwrap_or_else(|| panic!("{why}: {rows:?}"));
            if at > 0 && rows[at - 1]["kind"] == "model" && rows[at - 1]["disabled"] == true {
                assert_eq!(rows[at]["hint"], true, "a reason under its models stands with them: {why}");
            }
        }
        let Maker::Blocked(why) = listed.maker("retired-model") else { panic!("a retired model can't make images") };
        assert!(!listed.says(&why), "one the picker doesn't list, the canvas says why");
    }

    #[test]
    fn choosing_keeps_what_the_new_model_offers() {
        let picker = aero();
        let astra = &picker.models[0];
        let fresh = model_choice(None, Harness::Aero, astra, "GPT-6.3 Astra");
        assert_eq!((fresh.provider, fresh.model.as_str(), fresh.effort.as_deref(), fresh.image.as_deref()), (Provider::Aero, "pm/openai/gpt-6.3-astra", Some("medium"), None));
        let high = ModelChoice { effort: Some("high".into()), image: Some("nano-banana-pro".into()), ..fresh.clone() };
        let codex = model("gpt-6.3-codex", "GPT-6.3 Codex", &["low", "medium", "high", "xhigh"], true);
        let moved = model_choice(Some(&high), Harness::Chatgpt, &codex, "GPT-6.3 Codex");
        assert_eq!((moved.provider, moved.effort.as_deref(), moved.image.as_deref()), (Provider::Chatgpt, Some("high"), Some("nano-banana-pro")));
        let opus = &picker.models[1];
        assert_eq!(model_choice(Some(&high), Harness::Aero, opus, "Claude Opus 5.5").effort, None, "no levels, none kept");
        let image = image_choice(None, Harness::Claude, "chatgpt").unwrap();
        assert_eq!((image.provider, image.model.as_str(), image.image.as_deref()), (Provider::Claude, "", Some("chatgpt")), "choosing images chooses no agent");
        assert_eq!(image_choice(Some(&image), Harness::Aero, pm_storyboard::DEFAULT_IMAGE_MODEL), None, "back to the default image model, nothing is chosen");
        assert_eq!(image_choice(None, Harness::Aero, pm_storyboard::DEFAULT_IMAGE_MODEL), None, "nothing chosen, nothing saved");
        let mut doc = Document::new("Ent");
        doc.apply(&[Op::Model { model: Some(image.clone()) }]).expect("a board may choose only its images");
        assert_eq!(image_choice(Some(&high), Harness::Aero, pm_storyboard::DEFAULT_IMAGE_MODEL).unwrap().image, None);
        let kept = image_choice(Some(&high), Harness::Claude, "chatgpt").unwrap();
        assert_eq!((kept.provider, kept.model.as_str(), kept.effort.as_deref(), kept.image.as_deref()), (Provider::Aero, "pm/openai/gpt-6.3-astra", Some("high"), Some("chatgpt")), "the agent stays as chosen");
        let then = model_choice(Some(&image), Harness::Aero, astra, "GPT-6.3 Astra");
        assert_eq!((then.model.as_str(), then.image.as_deref()), ("pm/openai/gpt-6.3-astra", Some("chatgpt")), "choosing the agent keeps the images");
        let (menu, values) = levels(&codex, Some(&moved));
        assert_eq!(menu["menu"], "effort");
        assert_eq!(values, ["effort:low", "effort:medium", "effort:high", "effort:xhigh"]);
        assert_eq!(menu["options"][3]["label"], "Extra high");
        assert_eq!(menu["options"][2]["checked"], true);
    }

    #[test]
    fn the_picker_names_models_as_the_composer_does() {
        let models = vec![
            model("opus", "Opus 5.5", &[], true),
            model("opus-1m", "Opus 5.5 (1M context)", &[], false),
            model("sonnet", "Sonnet 5 (200K context)", &[], false),
        ];
        assert_eq!(chooser_name(&models, &models[0]), "Opus 5.5");
        assert_eq!(chooser_name(&models, &models[1]), "Opus 5.5 (1M)");
        assert_eq!(chooser_name(&models, &models[2]), "Sonnet 5");
        assert_eq!(effort_label("xhigh"), "Extra high");
        assert_eq!(effort_label("turbo"), "Turbo");
        assert_eq!(aero_mark("pm/google/gemini"), "compatible");
        assert_eq!(default_model(&models).map(|m| m.id.as_str()), Some("opus"));
    }

    #[test]
    fn a_storyboard_redraw_asks_the_boards_image_model_for_its_frame_in_its_shape() {
        let mut doc = Document::new("Ent");
        let frame = doc.fresh_id();
        let k = Kind::Frame(Frame { title: "Opening".into(), ..Default::default() });
        doc.apply(&[Op::Add { element: Element::new(frame, 0., 0., 1920., 1080., k), index: None }]).unwrap();
        let note = doc.fresh_id();
        let mut n = Element::new(note, 10., 10., 200., 200., Kind::Note(Note { text: "Skyline at dusk".into(), ..Default::default() }));
        n.frame = Some(frame);
        doc.apply(&[Op::Add { element: n, index: None }]).unwrap();
        let request = redraw_request(&doc, frame).unwrap();
        assert_eq!(request.model, Some(imagegen::Model::Aero(pm_storyboard::DEFAULT_IMAGE_MODEL.into())));
        assert_eq!(request.aspect.as_deref(), Some("16:9"));
        assert!(request.prompt.contains("Frame: “Opening”") && request.prompt.contains("Notes: Skyline at dusk"), "{}", request.prompt);
        assert!(request.images.is_empty(), "the frame's picture is added once painted");
        let picture = Request { images: vec![vec![1, 2, 3]], ..request };
        assert_eq!(picture.images[0], [1, 2, 3], "the frame is the first image");
        doc.apply(&[Op::Model { model: Some(ModelChoice { provider: Provider::Chatgpt, model: "gpt-6.3".into(), label: None, effort: None, image: Some("chatgpt".into()), extra: Default::default() }) }]).unwrap();
        assert_eq!(redraw_request(&doc, frame).unwrap().model, Some(imagegen::Model::Chatgpt));
        assert!(redraw_request(&doc, note).is_none(), "only a frame is redrawn");
    }

    #[test]
    fn a_made_storyboard_image_remembers_how_it_was_made() {
        let frame = Id::parse("abcd1234").unwrap();
        let g = generated("Redraw this", "nano-banana-pro", Some(frame));
        assert_eq!((g.provider, g.from, g.prompt.as_str()), (Provider::Aero, Some(frame), "Redraw this"));
        assert!(g.at.ends_with('Z'), "{}", g.at);
        assert_eq!(generated("a kite", "chatgpt", None).provider, Provider::Chatgpt);
        assert_eq!(aspect("16:9"), (16., 9.));
    }

    #[test]
    fn a_storyboard_frame_is_cropped_from_its_picture() {
        let mut picture = image::RgbaImage::new(200, 100);
        for (x, _, p) in picture.enumerate_pixels_mut() {
            *p = if x < 100 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) };
        }
        let mut png = Vec::new();
        picture.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let view = pm_mcp::storyboard::View { png, width: 200, height: 100, bounds: [-100., -50., 400., 200.] };
        let cropped = crop(&view, &Rect::new(100., -50., 200., 200.)).unwrap();
        let read = image::load_from_memory(&cropped).unwrap().to_rgba8();
        assert_eq!(read.dimensions(), (100, 100));
        assert_eq!(read.get_pixel(50, 50).0, [0, 0, 255, 255]);
        assert!(crop(&view, &Rect::new(900., 900., 10., 10.)).is_err());
    }
}
