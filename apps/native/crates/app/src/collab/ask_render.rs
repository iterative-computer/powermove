//! Asking someone in a shared project to render it, from the Export sheet:
//! who can, how far they are, and the video they send back. The sheet shows
//! what [`Asking::shown`] says and sends what is pressed back here.
use pm_environment::{here, words::COMPUTER};
use super::{render_sheet::{self, listed}, settings::sure, told::Told};
use crate::{
    alert::Button,
    session::Controller,
    sharing::{Ask, AskedRender, Done},
};
use gpui::{App, AppContext as _, Context, WeakEntity};
use pm_cloud_client::{
    Cloud, Error,
    shared::render::{fetch_video, render_people},
    transfer::Transfer,
    wire::{
        Uuid,
        renders::{LastSeen, RenderFailure, RenderPeople, RenderPerson, RenderRequest, RenderState},
    },
};
use pm_compat_runner::shared_mac::{By, roomy};
use pm_mcp::services::VideoOptions;
use pm_project_history::BranchId;
use pm_promedia::export_panel::Options;
use pm_protocol::priority::ExportFormat;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// How often the open sheet asks how far it is.
const EVERY: Duration = Duration::from_secs(5);
/// What an agent does first: who renders draws what the project's others have.
const NOT_PUSHED: &str = "What’s on screen isn’t what the others have yet. Pull what is newer, push this project, then ask again.";

/// What the Export sheet knows of the open project's renders by others.
#[derive(Default)]
pub struct Asking {
    /// The session's project.
    project: String,
    people: Option<Result<RenderPeople, String>>,
    /// The last one this account asked for, until it is closed.
    render: Option<RenderRequest>,
    /// What was pressed last and couldn't be done; true: a push would help.
    refused: Option<(String, bool)>,
    /// The press on its way.
    waits: bool,
    /// Goes up when one goes out and when it came back. What was read before
    /// it did is older than what is shown.
    presses: u32,
    video: Option<Video>,
    /// Goes up when something else has the sheet turn to asking someone.
    wanted: u32,
    follows: bool,
    shown: Value,
}
enum Video {
    Getting(Transfer),
    Saved(PathBuf),
}
type Read = Option<(RenderPeople, Option<RenderRequest>)>;

/// Whether `person` has all the version needs, or what they lack.
pub(super) fn lacks(person: &RenderPerson, people: &RenderPeople) -> Vec<String> {
    let theirs = |by: &Option<pm_cloud_client::wire::sync::Who>| {
        by.as_ref().is_some_and(|who| who.id == person.user.id)
    };
    (people.absent.iter())
        .filter(|file| file.state != "drive" || !theirs(&file.by.user))
        .map(|file| file.name.clone())
        .collect()
}
fn seen(at: LastSeen) -> &'static str {
    match at {
        LastSeen::Now => here!("Powermove is open on their Mac."),
        LastSeen::Day => "They had Powermove open in the last day.",
        LastSeen::Week => "They had Powermove open this week.",
    }
}
fn why_failed(why: RenderFailure) -> &'static str {
    match why {
        RenderFailure::FilesMissing => here!("Some footage isn’t on their Mac."),
        RenderFailure::FontsMissing => here!("Their Mac doesn’t have one of the fonts."),
        RenderFailure::ExtensionMissing => here!("Their Mac couldn’t get one of the extensions."),
        RenderFailure::ExtensionFailed => "One of the extensions stopped working there.",
        RenderFailure::DiskFull => "Their disk is full.",
        RenderFailure::Stopped => "They stopped it.",
        RenderFailure::Failed => here!("Something went wrong on their Mac."),
    }
}
fn percent(share: f64) -> String {
    format!("{} %", (share.clamp(0., 1.) * 100.).round())
}
impl Asking {
    fn press(&mut self, waits: bool) {
        self.waits = waits;
        self.presses += 1;
    }
    /// The one read when there had been so many `presses`.
    fn read(&mut self, render: Option<RenderRequest>, presses: u32) {
        if !self.waits && self.presses == presses {
            self.render = render;
        }
    }
    fn people(&self) -> Value {
        let Some(Ok(people)) = &self.people else {
            return json!(self.people.as_ref().map(|_| Vec::<Value>::new()));
        };
        let shown = people.people.iter().filter_map(|person| {
            let (at, lacks) = (person.seen?, lacks(person, people));
            let note = match &lacks[..] {
                [] => seen(at).to_owned(),
                names => format!("Their {COMPUTER} doesn’t have {}.", listed(names)),
            };
            Some(json!({ "id": person.user.id, "name": person.user.name, "note": note, "can": lacks.is_empty() }))
        });
        shown.collect()
    }
    /// Why nobody can be asked.
    fn problem(&self) -> Option<String> {
        Some(match self.people.as_ref()? {
            Err(why) => why.clone(),
            Ok(people) if people.commit.is_none() => "Push the project first. Nobody has it yet.".into(),
            Ok(people) if people.people.is_empty() => "Nobody else is in this project.".into(),
            Ok(people) if people.people.iter().all(|person| person.seen.is_none()) => {
                "Nobody else had Powermove open this week.".into()
            }
            Ok(_) => return None,
        })
    }
    /// The line under the settings: how the last one goes.
    fn line(&self) -> Option<Value> {
        let line = |title: String, note: &str, action: Option<(&str, &str)>, closes: bool| {
            json!({ "title": title, "note": note, "closes": closes,
                "action": action.map(|(id, label)| json!({ "id": id, "label": label })) })
        };
        let warning = |mut line: Value| {
            line["warning"] = json!(true);
            line
        };
        if self.waits && self.render.is_none() {
            return Some(line("Asking…".into(), "", None, false));
        }
        if let Some((why, push)) = &self.refused {
            return Some(warning(line(why.clone(), "", push.then_some(("push", "Push…")), true)));
        }
        let render = self.render.as_ref()?;
        let name = render.to.as_ref().map_or("They", |who| who.name.as_str());
        let cancel = Some(("cancel", "Cancel"));
        Some(match render.state {
            RenderState::Asked => {
                line(format!("Waiting for {name}"), "They see it in Powermove, and can say no.", cancel, false)
            }
            RenderState::Accepted => {
                let share = f64::from(render.drawn) / 1000.;
                let mut line = line(format!("{name} is rendering it"), &percent(share), cancel, false);
                line["value"] = json!(share);
                line
            }
            RenderState::Declined => warning(line(format!("{name} can’t render it"), "", None, true)),
            RenderState::Expired => {
                warning(line(format!("{name} didn’t answer in a week"), "", None, true))
            }
            RenderState::Failed => {
                let why = render.failure.as_ref().map_or(RenderFailure::Failed, |failure| failure.reason);
                warning(line(format!("{name} couldn’t finish it"), why_failed(why), None, true))
            }
            RenderState::Done => match &self.video {
                Some(Video::Getting(transfer)) => {
                    let progress = transfer.progress();
                    let share = progress.done() as f64 / progress.total().max(1) as f64;
                    let mut line = line("Getting the video".into(), &percent(share), Some(("stop", "Stop")), false);
                    line["value"] = json!(share);
                    line
                }
                Some(Video::Saved(_)) => {
                    line("The video is saved".into(), "", Some(("show", pm_environment::SHOW_IN_FOLDER)), true)
                }
                None if render.video.as_ref().is_some_and(|video| video.state == "stored") => {
                    line(format!("{name} finished the video"), "", Some(("save", "Save…")), true)
                }
                None => {
                    let note = "It isn’t in the cloud any more. Ask for it again.";
                    warning(line(format!("{name} finished the video"), note, None, true))
                }
            },
            RenderState::Cancelled => return None,
        })
    }
    fn shown(&self) -> Value {
        json!({
            "people": self.people(), "problem": self.problem(), "wanted": self.wanted,
            "waits": self.waits || matches!(&self.render, Some(render) if !over(render.state)),
            "line": self.line(),
        })
    }
}
fn over(state: RenderState) -> bool {
    !matches!(state, RenderState::Asked | RenderState::Accepted)
}
/// The newest one `account` asked for that wasn't closed yet.
fn newest(all: Vec<RenderRequest>, account: &str, closed: &Closed) -> Option<RenderRequest> {
    let mine = all.into_iter().filter(|render| {
        render.from.as_ref().is_some_and(|who| who.id == account)
            && render.state != RenderState::Cancelled
            && !closed.has(render)
    });
    mine.max_by_key(|render| (!over(render.state), render.asked_at))
}
/// Those whose line was closed, by when they were asked: the last [`KEPT`].
/// What ended and was asked for before all of those is long over, too.
#[derive(Default, Serialize, Deserialize)]
struct Closed(BTreeSet<(i64, String)>);
const KEPT: usize = 100;
impl Closed {
    fn file(profile: &Path) -> PathBuf {
        profile.join("renders").join("closed")
    }
    fn read(profile: &Path) -> Self {
        let bytes = fs::read(Self::file(profile)).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }
    fn has(&self, render: &RenderRequest) -> bool {
        let one = (render.asked_at.0, render.id.to_string());
        let oldest = self.0.first().filter(|_| self.0.len() >= KEPT);
        self.0.contains(&one) || over(render.state) && oldest.is_some_and(|oldest| one < *oldest)
    }
    fn close(profile: &Path, render: &RenderRequest) -> std::io::Result<()> {
        let mut all = Self::read(profile);
        all.0.insert((render.asked_at.0, render.id.to_string()));
        while all.0.len() > KEPT {
            all.0.pop_first();
        }
        fs::create_dir_all(profile.join("renders"))?;
        fs::write(Self::file(profile), serde_json::to_vec(&all)?)
    }
}
fn read(cloud: &Cloud, (project, branch): (&Uuid, &BranchId), account: &str, profile: &Path) -> Result<Read, Error> {
    let mine = newest(cloud.renders(project)?, account, &Closed::read(profile));
    Ok(Some((render_people(cloud, project, branch)?, mine)))
}
impl Controller {
    /// Has the Export sheet offer other people's Macs, for a shared project,
    /// and follow what was asked of them while it is open.
    pub(crate) fn look_for_renders(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.session.as_ref().map(|session| session.project.clone()) else {
            return;
        };
        let asking = &mut self.builtins.asking;
        if asking.project != project {
            if let Some(Video::Getting(transfer)) = &asking.video {
                transfer.cancel();
            }
            let (follows, wanted) = (asking.follows, asking.wanted);
            *asking = Asking { project: project.clone(), follows, wanted, ..Default::default() };
            self.publish_asking(Value::Null);
        }
        if crate::sharing::status(&project, cx).is_some_and(|status| status.state.is_some()) {
            self.show_asking();
        }
        if std::mem::replace(&mut self.builtins.asking.follows, true) {
            return;
        }
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                let Ok(work) = this.update(cx, |v, cx| v.read_renders(cx)) else { return };
                if let Some((project, presses, work)) = work {
                    let answer = cx.background_spawn(async move { work() }).await;
                    let _ = this.update(cx, |v, _| v.renders_read(&project, presses, answer));
                }
                cx.background_executor().timer(EVERY).await;
                let open = this.update(cx, |v, _| {
                    let open = v.builtins.windows.contains_key("export");
                    v.builtins.asking.follows = open;
                    open
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }
    /// What reads them, with the project and the press it is as new as.
    fn read_renders(&self, cx: &mut App) -> Option<(String, u32, Box<dyn FnOnce() -> Result<Read, Error> + Send>)> {
        let here = self.sharing(cx)?;
        let (name, profile) = (self.session.as_ref()?.project.clone(), self.profile.clone());
        let work = move || {
            #[cfg(debug_assertions)]
            let made = super::fake_project::project().map(|_| super::fake_project::id());
            #[cfg(not(debug_assertions))]
            let made = None;
            let project = match made {
                Some(made) => Some((made, BranchId::default())),
                None => here.shared(By::Person, |shared| {
                    let branch = shared.history.branch()?;
                    Ok(shared.link()?.map(|link| (link.project, branch)))
                })?,
            };
            let Some((project, branch)) = project else {
                return Ok(None);
            };
            read(&here.cloud, (&project, &branch), &here.account.id, &profile)
        };
        Some((name, self.builtins.asking.presses, Box::new(work)))
    }
    fn renders_read(&mut self, project: &str, presses: u32, answer: Result<Read, Error>) {
        let asking = &mut self.builtins.asking;
        if asking.project != project {
            return;
        }
        match answer {
            // Not shared: the sheet stays as it always was.
            Ok(None) => return self.publish_asking(Value::Null),
            Ok(Some((people, render))) => {
                asking.people = Some(Ok(people));
                asking.read(render, presses);
            }
            // What was known stands until the cloud is there again.
            Err(why) if !matches!(asking.people, Some(Ok(_))) => {
                asking.people = Some(Err(super::why(&why)));
            }
            Err(_) => {}
        }
        self.show_asking();
    }
    fn show_asking(&mut self) {
        let shown = self.builtins.asking.shown();
        self.publish_asking(shown);
    }
    fn publish_asking(&mut self, shown: Value) {
        if self.builtins.asking.shown == shown {
            return;
        }
        if let Some(runtime) = &self.builtins.runtime {
            let _ = runtime.observe_export_ask(shown.clone());
            self.builtins.asking.shown = shown;
        }
    }
    /// Turns the open Export sheet to asking someone.
    pub(crate) fn turn_to_asking(&mut self) {
        self.builtins.asking.wanted += 1;
        self.show_asking();
    }
    pub(crate) fn can_ask_someone(&self) -> bool {
        !self.builtins.asking.shown.is_null()
    }

    /// Ask was pressed: `to`, their account, and the sheet's `options`.
    pub(crate) fn ask_someone(&mut self, input: &Value, cx: &mut Context<Self>) {
        let Some(to) = input["to"].as_str() else {
            return;
        };
        let mut options = input["options"].clone();
        if let Some(options) = options.as_object_mut() {
            // Made from the originals, whatever this Mac's own exports use.
            options.remove("useProxies");
        }
        let options = pm_builtins::delivery::options(&options);
        let asked = options.and_then(|options| self.render_to_ask(to, &options));
        self.ask_for(asked, cx);
    }
    /// The open composition as `options` say it, for `to` to render.
    fn render_to_ask(&self, to: &str, options: &Options) -> Result<AskedRender, String> {
        let published = self.published.as_ref().ok_or("Nothing to render")?;
        let planned = pm_builtins::delivery::plan(&published.snapshot, options, self.time())?;
        Ok(AskedRender {
            id: Uuid::random().map_err(|e| e.to_string())?,
            to: to.to_owned(),
            comp: published.snapshot.render_comp(),
            settings: planned.settings.ok_or("Nothing to render")?,
        })
    }
    /// An agent has the person ask `name`, whose account is `to`: they see
    /// whom and for what, once the others have what is on screen.
    pub(super) fn agent_asks_for(&mut self, to: String, name: String, video: VideoOptions, told: Told, cx: &mut Context<Self>) {
        let options = self.agent_options(&video);
        let asked = match options.and_then(|options| self.render_to_ask(&to, &options)) {
            Ok(asked) => asked,
            Err(why) => return told.failed(&why),
        };
        let Some(look) = self.sharing_look(cx).filter(|_| !self.edited()) else {
            return told.failed(NOT_PUSHED);
        };
        let title = format!("Ask {name} to render “{}”?", self.composition_name());
        let says = format!(
            "{}, {}. {name} sees it in Powermove, and can say no. The video goes to the project when it’s done.",
            render_sheet::video(&asked.settings),
            render_sheet::size(&asked.settings)
        );
        let look = cx.background_spawn(async move { look() });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let looked = look.await;
            let window = match looked {
                Ok(Some(state)) if state.ahead + state.behind.count() == 0 => {
                    this.update(cx, |v, _| v.at().window)
                }
                Ok(_) => return told.failed(NOT_PUSHED),
                Err(error) => return told.failed(&super::why(&error)),
            };
            let Ok(window) = window else { return };
            cx.update(|cx| {
                sure(&window, title, says, Button::new("Ask", true).default(), cx, move |cx| {
                    let _ = this.update(cx, |v, cx| v.telling(told, cx, |v, cx| v.ask_for(Ok(asked), cx)));
                })
            });
        })
        .detach();
    }
    /// An agent's `video` as the Export sheet's options.
    fn agent_options(&self, video: &VideoOptions) -> Result<Options, String> {
        let comp = self.composition().ok_or("Nothing to render")?;
        let number = |key: &str| comp.get(key).and_then(crate::node_number);
        let frame = json!({ "w": number("w"), "h": number("h"), "fps": number("fps") });
        crate::mcp_services::sheet_options(&frame, video).map_err(|error| error.message)
    }
    fn composition(&self) -> Option<&pm_model::Node> {
        let snapshot = &self.published.as_ref()?.snapshot;
        pm_kernel::model::comp_node(snapshot.root()?, Some(&snapshot.render_comp()))
    }
    fn composition_name(&self) -> String {
        let name = self.composition().and_then(|comp| crate::node_string(comp.get("name")?));
        name.unwrap_or("Untitled").to_owned()
    }
    fn ask_for(&mut self, asked: Result<AskedRender, String>, cx: &mut Context<Self>) {
        self.builtins.asking.refused = None;
        let busy = "The project is still being pushed or pulled. Ask again when that’s done.";
        let asked = asked.and_then(|asked| {
            self.share(Ask::Render(Box::new(asked)), cx).then_some(()).ok_or(busy.to_owned())
        });
        match asked {
            Err(why) => self.builtins.asking.refused = Some((why, false)),
            Ok(()) => {
                self.builtins.asking.press(true);
                self.builtins.asking.render = None;
            }
        }
        self.show_asking();
    }
    /// What came of it.
    pub(crate) fn asked_someone(&mut self, done: Result<Done, Error>) {
        let told = std::mem::take(&mut self.sync.agent);
        let asking = &mut self.builtins.asking;
        asking.press(false);
        match done {
            Ok(Done::Asked(render)) => {
                told.done(json!({ "asked": render.to.as_ref().map(|who| &who.name) }));
                (asking.render, asking.video) = (Some(*render), None);
            }
            Ok(_) => {
                told.failed(NOT_PUSHED);
                let why = "What’s on screen isn’t pushed yet, so nobody else has it.";
                asking.refused = Some((why.into(), true));
            }
            Err(error) => {
                let why = super::why(&error);
                told.failed(&why);
                asking.refused = Some((why, false));
            }
        }
        self.show_asking();
    }

    /// A button of the line under the settings.
    pub(crate) fn asking_pressed(&mut self, action: &str, cx: &mut Context<Self>) {
        let asking = &mut self.builtins.asking;
        match action {
            "push" => {
                asking.refused = None;
                self.close_export_sheet(cx);
                self.sync_clicked(cx);
            }
            "close" if asking.refused.take().is_some() => {}
            "close" => {
                asking.press(asking.waits);
                asking.video = None;
                if let Some(render) = asking.render.take()
                    && let Err(error) = Closed::close(&self.profile, &render)
                {
                    eprintln!("[cloud] a render's line comes back: {error}");
                }
            }
            "cancel" => self.cancel_asked(cx),
            "stop" => {
                if let Some(Video::Getting(transfer)) = &asking.video {
                    transfer.cancel();
                }
            }
            "save" => self.save_video(cx),
            "show" => {
                if let Some(Video::Saved(path)) = &asking.video {
                    crate::platform::reveal(path);
                }
            }
            _ => {}
        }
        self.show_asking();
    }
    fn cancel_asked(&mut self, cx: &mut Context<Self>) {
        let asking = &mut self.builtins.asking;
        let Some(render) = asking.render.as_ref().filter(|_| !asking.waits) else {
            return;
        };
        let (project, id, this) = (render.project_id.clone(), render.id.clone(), cx.entity().downgrade());
        asking.press(true);
        cx.defer(move |cx| {
            super::run(cx, move |cloud| cloud.cancel_render(&project, &id), move |answer, cx| {
                let _ = this.update(cx, |v, _| {
                    let asking = &mut v.builtins.asking;
                    asking.press(false);
                    match answer {
                        // It may have ended just before.
                        Ok(render) => asking.render = Some(render),
                        Err(error) => asking.refused = Some((super::why(&error), false)),
                    }
                    v.show_asking();
                });
            });
        });
    }
    /// Asks where the finished video goes, and brings it there.
    fn save_video(&mut self, cx: &mut Context<Self>) {
        let asking = &self.builtins.asking;
        let (Some(render), None) = (asking.render.clone(), &asking.video) else {
            return;
        };
        let Some(cloud) = super::cloud(cx) else {
            return;
        };
        let extension = match render.settings.format {
            ExportFormat::ProRes { .. } => "mov",
            ExportFormat::Webm { .. } => "webm",
            _ => "mp4",
        };
        let root = self.published.as_ref().and_then(|p| p.snapshot.root());
        let name = root.and_then(|root| crate::node_string(root.get("name")?)).unwrap_or("Untitled");
        let folder = crate::platform::last_export_folder();
        let picker = crate::platform::export_destination_in(
            &self.host.borrow().window,
            false,
            &format!("{name}.{extension}"),
            folder.as_deref(),
        );
        let (profile, project) = (self.profile.clone(), asking.project.clone());
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Some(to) = picker.recv().await.ok().flatten() else { return };
            crate::platform::exported_to(&to);
            let transfer = Transfer::default();
            let shows = |v: &mut Self, video: Option<Video>| {
                if v.builtins.asking.project == project {
                    v.builtins.asking.video = video;
                    v.show_asking();
                }
            };
            let getting = Video::Getting(transfer.clone());
            let _ = this.update(cx, |v, _| shows(v, Some(getting)));
            let work = cx.background_spawn({
                let (to, transfer) = (to.clone(), transfer.clone());
                let fetch = move || fetch_video(&cloud, &profile, &render, &to, &transfer);
                async move { roomy(fetch).unwrap_or_else(|e| Err(Error::Here(e.to_string()))) }
            });
            while !work.is_ready() {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let _ = this.update(cx, |v, _| v.show_asking());
            }
            let ended = work.await;
            let _ = this.update(cx, |v, cx| {
                let line = match &ended {
                    Ok(()) => format!("Saved {}", crate::export_coordinator::shown_name(&to)),
                    Err(error) => super::why(error),
                };
                shows(v, ended.is_ok().then_some(Video::Saved(to)));
                if matches!(ended, Err(Error::Stopped)) {
                    return;
                }
                if ended.is_err() && v.builtins.asking.project == project {
                    v.builtins.asking.refused = Some((line.clone(), false));
                    v.show_asking();
                }
                crate::notifications::export_finished(ended.is_ok(), &line, cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: u32) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }
    fn people(absent: Value) -> RenderPeople {
        let person = |id: &str, name: &str, seen: Option<&str>| json!({ "user": { "id": id, "name": name }, "as": "member", "seen": seen });
        serde_json::from_value(json!({ "commit": "a".repeat(40), "absent": absent, "people": [
            person("ana", "Ana", Some("now")), person("sam", "Sam", Some("week")), person("noor", "Noor", None),
        ] }))
        .unwrap()
    }
    fn request(n: u32, state: &str, asked: u32) -> RenderRequest {
        serde_json::from_value(json!({
            "id": id(n), "projectId": id(90), "commit": "a".repeat(40), "comp": "main", "extensions": [],
            "settings": {
                "format": { "kind": "proRes", "profile": "hq" }, "alpha": "none", "quality": "high",
                "size": { "width": 3840, "height": 2160 }, "frameRate": { "num": 24, "den": 1 },
                "range": { "start": 0, "end": 705_600_000_i64 }, "audio": true, "motionBlur": true,
                "color": { "kind": "rec709Broadcast" }, "precision": "float16", "dither": true,
                "draftFromProxies": false, "delivery": { "hideCaptions": false, "withoutDolbyVision": false },
            },
            "from": { "id": "me", "name": "Robin" }, "to": { "id": "ana", "name": "Ana" }, "state": state,
            "askedAt": format!("2026-12-24T10:00:{asked:02}.000Z"), "expiresAt": "2026-12-31T10:00:00.000Z",
            "answeredAt": null, "endedAt": null, "drive": [], "drawn": 420, "failure": null, "video": null,
        }))
        .unwrap()
    }
    #[test]
    fn only_someone_with_all_of_it_can_be_asked() {
        let file = |by: &str| json!({ "sha256": "b".repeat(64), "size": 9, "state": "drive", "name": "Boat.mov", "yours": false,
            "by": { "user": { "id": by, "name": by }, "as": "member", "at": null } });
        let asking = Asking { people: Some(Ok(people(json!([file("ana")])))), ..Default::default() };
        let shown = asking.people();
        assert_eq!(shown.as_array().unwrap().len(), 2, "who wasn't there lately isn't offered: {shown}");
        assert_eq!((&shown[0]["can"], &shown[1]["can"]), (&json!(true), &json!(false)));
        assert_eq!(shown[1]["note"], pm_environment::here!("Their Mac doesn’t have “Boat.mov”."));
        // Not in the cloud, nor here to send: this account's own file.
        let asking = Asking { people: Some(Ok(people(json!([file("me")])))), ..Default::default() };
        assert!(asking.people().as_array().unwrap().iter().all(|person| person["can"] == false));
        let mut nobody = people(json!([]));
        nobody.people.drain(..2);
        let asking = Asking { people: Some(Ok(nobody)), ..Default::default() };
        assert!(asking.problem().unwrap().contains("this week"));
    }
    #[test]
    fn the_newest_ones_own_is_shown_until_it_is_closed() {
        let mut theirs = request(9, "asked", 50);
        theirs.from = theirs.to.clone();
        let all = vec![request(1, "asked", 1), request(2, "declined", 2), request(3, "cancelled", 3), theirs];
        let none = Closed::default();
        assert_eq!(newest(all.clone(), "me", &none).unwrap().id.as_str(), id(1), "one that goes on comes first");
        assert_eq!(newest(all[1..].to_vec(), "me", &none).unwrap().id.as_str(), id(2));

        // However many are closed after it, on any project, it stays closed.
        let profile = tempfile::tempdir().unwrap();
        let mut old = request(200, "declined", 2);
        for n in 0..150 {
            Closed::close(profile.path(), &old).unwrap();
            let closed = Closed::read(profile.path());
            for asked in 0..=n {
                old.asked_at.0 = all[1].asked_at.0 + i64::from(asked);
                old.id = Uuid::new(id(200 + asked)).unwrap();
                assert!(newest(vec![old.clone()], "me", &closed).is_none(), "{asked} after {n}");
            }
            old.asked_at.0 += 1;
            old.id = Uuid::new(id(201 + n)).unwrap();
            assert!(newest(vec![old.clone()], "me", &closed).is_some());
        }
        assert_eq!(Closed::read(profile.path()).0.len(), KEPT);
        let goes_on = request(1, "accepted", 1);
        assert!(newest(vec![goes_on], "me", &Closed::read(profile.path())).is_some());
    }
    #[test]
    fn an_answer_older_than_a_press_changes_nothing() {
        let mut asking = Asking { render: Some(request(1, "done", 1)), ..Default::default() };
        let reading = asking.presses;
        asking.press(false);
        asking.render = None;
        asking.read(Some(request(1, "done", 1)), reading);
        assert!(asking.render.is_none(), "it was closed");
        let reading = asking.presses;
        asking.press(true);
        asking.press(false);
        asking.render = Some(request(2, "asked", 2));
        asking.read(None, reading);
        assert_eq!(asking.render.as_ref().unwrap().id.as_str(), id(2), "it was asked for");
        asking.read(Some(request(2, "accepted", 2)), asking.presses);
        assert_eq!(asking.render.unwrap().state, RenderState::Accepted);
    }
    #[test]
    fn every_end_says_what_happened() {
        let line = |state: &str| Asking { render: Some(request(1, state, 1)), ..Default::default() }.line();
        let going = line("accepted").unwrap();
        assert_eq!((&going["title"], &going["note"]), (&json!("Ana is rendering it"), &json!("42 %")));
        assert!(line("cancelled").is_none());
        for state in ["declined", "expired", "failed", "done"] {
            let line = line(state).unwrap();
            assert!(line["closes"] == true && line["warning"] == true, "{state}: {line}");
        }
    }
}
