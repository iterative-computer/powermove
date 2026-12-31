//! The export sheet set to a review link: whom it can go to, what stands in
//! the way and how out of it, and what Send freezes. The sheet shows what
//! [`Controller::link_facts`] says and sends what is pressed back here.
use super::{Going, Order, account, film::{self, Comp, Size}, go, here, off, own_id, queue, tell, took};
use crate::{
    collab,
    export_coordinator::Frozen,
    render_queue::{Left, ToClient},
    review::links,
    session::Controller,
};
use gpui::{App, ClipboardItem, Context, WeakEntity};
use pm_cloud_client::{
    Error,
    wire::{
        Sha1, Uuid,
        people::{Workspace, WorkspaceRole},
        reviews::{May, NewReview, NewVideo, NoteState, Review, ReviewNote, ReviewState, VideoState},
    },
};
use pm_export::render::{OfflineClip, offline_media_with_audio};
use pm_kernel::Published;
use pm_project_history::Author;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

/// How often the open sheet looks at the edit and the links again.
const EVERY: Duration = Duration::from_millis(500);
/// The names of a client and of a video, and a password, as the wire has them.
const CLIENT: usize = 60;
const TITLE: usize = 120;
const PASSWORD: std::ops::RangeInclusive<usize> = 4..=200;

#[derive(Default)]
pub struct Sheet {
    /// The session's project.
    project: String,
    /// The workspace whose storage was looked at, and whether it is full.
    room: Option<(String, bool)>,
    /// The person sends it without the clips that are missing, or from the
    /// small copies.
    without: bool,
    small: bool,
    /// The clips that are missing, and those here as small copies only, as of
    /// a revision.
    clips: Option<((u64, u64), Vec<OfflineClip>, Vec<OfflineClip>)>,
    /// Why what was pressed last couldn't be done.
    refused: Option<String>,
    waits: bool,
    /// Goes up when something else has the sheet turn to a link: `to`, or to
    /// choose one.
    wanted: u32,
    to: Option<Uuid>,
    follows: bool,
    shown: Value,
}
/// What Send was pressed with.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pressed {
    /// The link it goes to; a new one is made for `client` without.
    to: Option<Uuid>,
    #[serde(default)]
    client: String,
    #[serde(default)]
    title: String,
    size: String,
    /// The whole composition, not the work area.
    all: bool,
    #[serde(default)]
    password: String,
    /// In so many days, `None` never.
    ends: Option<u32>,
    #[serde(default)]
    download: bool,
    #[serde(default)]
    done: Vec<Uuid>,
}

/// Why nothing can be sent, and the ways out.
fn problem(title: impl Into<String>, note: impl Into<String>, actions: &[(&str, &str)]) -> Value {
    let actions: Vec<_> = actions.iter().map(|(id, label)| json!({ "id": id, "label": label })).collect();
    json!({ "title": title.into(), "note": note.into(), "actions": actions })
}
/// What a workspace that can't take a video says.
fn closed(workspace: &Workspace, full: bool) -> Option<Value> {
    let (name, owner) = (&workspace.name, workspace.role == WorkspaceRole::Owner);
    let of = |own: &'static str, ask: &str| if owner { own.to_owned() } else { format!("Ask an owner of {name} {ask}.") };
    let to = |label| if owner { vec![("workspace", label)] } else { vec![] };
    if workspace.suspended {
        return Some(problem(format!("{name} is suspended."), "Contact support to find out why.", &[]));
    }
    if !workspace.hosts {
        return Some(problem("Review links need Aero.", of("Your client needs nothing.", "to get it"), &to("See Plans…")));
    }
    full.then(|| {
        let note = of("Make room, or allow extra storage.", "to make room");
        problem(format!("{name} is out of cloud storage."), note, &to("Manage Storage…"))
    })
}
fn missing(clips: &[OfflineClip]) -> Option<Value> {
    let them = if clips.len() == 1 { "it" } else { "them" };
    let title = match clips {
        [] => return None,
        [one] => format!("“{}” isn’t on this Mac.", one.name),
        all => format!("{} clips aren’t on this Mac.", all.len()),
    };
    let label = if clips.len() == 1 { "Send Without It" } else { "Send Without Them" };
    Some(problem(title, format!("Relink {them} in Media, or send the video without {them}."), &[("without", label)]))
}
fn soft(clips: &[OfflineClip]) -> Option<Value> {
    let title = match clips {
        [] => return None,
        [one] => format!("“{}” is only here as a small copy.", one.name),
        all => format!("{} clips are only here as small copies.", all.len()),
    };
    let ways = [("originals", "Get Originals"), ("small", "Use Small Copies")];
    Some(problem(title, "They’re softer than the originals.", &ways))
}
/// A link as the sheet offers it, with what the client is told is done.
fn offered(review: &Review, notes: &[ReviewNote]) -> Value {
    let there = |state| !matches!(state, VideoState::Withdrawn);
    let told: BTreeSet<_> = review.videos.iter().filter(|v| there(v.state)).flat_map(|v| &v.done).collect();
    let fresh = notes.iter().filter(|note| note.state == NoteState::Done && !told.contains(&note.id));
    let done: Vec<_> = fresh.map(|note| json!({
        "id": note.id,
        "by": note.by.name,
        "text": if note.text.is_empty() { "A drawing".to_owned() } else { note.text.split_whitespace().collect::<Vec<_>>().join(" ") },
    })).collect();
    let next = review.videos.iter().map(|video| video.number).max().unwrap_or(0) + 1;
    json!({ "id": review.id, "client": review.client, "next": next, "done": done })
}
/// In `days` days, as the wire says it.
fn ends_at(days: u32) -> String {
    let now = pm_kernel::locks::now_ms() / 1000;
    pm_mcp::utc(now + u64::from(days) * 86_400)
}
/// The links of `document` that its open composition can be sent to.
fn links_of(document: &str, comp: &str, cx: &App) -> Vec<(Review, Vec<ReviewNote>)> {
    let mut all = links::of(document, cx);
    all.retain(|review| review.comp == comp && review.state == ReviewState::On && review.may == May::Send);
    all.into_iter().map(|review| { let notes = links::notes(&review.id, cx); (review, notes) }).collect()
}

impl Controller {
    pub(super) fn want_link(&mut self, to: Option<Uuid>) {
        self.builtins.sending.wanted += 1;
        self.builtins.sending.to = to;
    }
    /// What the client's page calls the video: the composition, or the project
    /// where that is all there is in it.
    fn film_title(&self, open: &Published) -> String {
        let root = open.snapshot.root();
        let name = |node: Option<&pm_model::Node>| node.and_then(|node| crate::node_string(node.get("name")?)).map(str::to_owned);
        let comp = root.and_then(|root| pm_kernel::model::comp_node(root, open.snapshot.open_comp().as_deref()));
        let project = crate::library_surface::model::shown_name(name(root).as_deref().unwrap_or("Untitled"), self.path.as_deref());
        let title = name(comp).filter(|_| open.snapshot.open_comp().is_some()).unwrap_or(project);
        title.chars().take(TITLE).collect()
    }
    /// The workspace the open project's links belong to, or why it has none.
    fn link_workspace(&self, cx: &App) -> Result<Option<Workspace>, Value> {
        if collab::cloud(cx).is_none() {
            let note = "Your client needs no account.";
            return Err(problem("Sign in to send a review link.", note, &[("signIn", "Sign In…")]));
        }
        let (link, place) = (self.cloud_link(), Default::default());
        let Some(scope) = collab::scope(&place, cx) else { return Ok(None) };
        let Some(lists) = collab::lists(cx) else {
            let Some(why) = collab::unread(cx) else { return Ok(None) };
            let (title, note) = why.split_once(". ").unwrap_or((&why, ""));
            return Err(problem(format!("{}.", title.trim_end_matches('.')), note, &[("again", "Try Again")]));
        };
        let noted = link.workspace.as_ref().map(Uuid::as_str);
        let id = match &link.project {
            Some(_) => noted.filter(|id| scope.name(id).is_some()),
            None => scope.workspace_of(noted),
        };
        let Some(id) = id else {
            return Err(problem("Guests of a project can’t send its links.", "Duplicate the project to send one of your own.", &[]));
        };
        Ok(lists.workspaces.iter().find(|workspace| workspace.id.as_str() == id).cloned())
    }
    fn link_facts(&mut self, cx: &App) -> Value {
        let Some(open) = self.published.clone() else { return Value::Null };
        let Some(comp) = Comp::of(&open) else { return Value::Null };
        let workspace = self.link_workspace(cx);
        let reads = matches!(workspace, Ok(None));
        let stands = match &workspace {
            Err(why) => Some(why.clone()),
            Ok(None) => None,
            Ok(Some(workspace)) => {
                let full = self.builtins.sending.room.as_ref().is_some_and(|(id, full)| *full && id == workspace.id.as_str());
                closed(workspace, full)
            }
        };
        let (missing_clips, small_clips) = self.clips_away(&open);
        let sheet = &self.builtins.sending;
        let stands = stands
            .or_else(|| missing(&missing_clips).filter(|_| !sheet.without))
            .or_else(|| soft(&small_clips).filter(|_| !sheet.small));
        let mut cant = serde_json::Map::new();
        for (id, size) in [("hd", Size::Hd), ("most", Size::Most)] {
            for (part, all) in [("all", true), ("part", false)] {
                if let Some((title, note)) = comp.problem(size, all) {
                    cant.insert(format!("{id}.{part}"), problem(title, note, &[]));
                }
            }
        }
        let seconds = |at: f64| format!("{at:.2}").trim_end_matches('0').trim_end_matches('.').to_owned();
        let links = links_of(own_id(&open), &open.snapshot.render_comp(), cx);
        json!({
            "title": self.film_title(&open),
            "links": links.iter().map(|(review, notes)| offered(review, notes)).collect::<Vec<_>>(),
            "most": comp.most(),
            "part": comp.work.map(|(from, to)| format!("{}–{} s", seconds(from), seconds(to))),
            "hdr": comp.hdr,
            "problem": stands,
            "cant": cant,
            "reads": reads,
            "refused": sheet.refused,
            "waits": sheet.waits,
            "wanted": sheet.wanted,
            "to": sheet.to,
        })
    }
    /// The clips of the open composition with no file here, and those with a
    /// small copy only.
    fn clips_away(&mut self, open: &Arc<Published>) -> (Vec<OfflineClip>, Vec<OfflineClip>) {
        let now = (open.revision(), self.builtins.media_observed);
        if let Some((_, missing, small)) = self.builtins.sending.clips.as_ref().filter(|(of, ..)| *of == now) {
            return (missing.clone(), small.clone());
        }
        let options = pm_promedia::export_panel::Options::new(1920, 1080, 30.);
        let small = self.small_clips(open, &self.media, &options);
        let snapshot = &open.snapshot;
        let mut missing =
            offline_media_with_audio(&snapshot.document, &snapshot.render_comp(), &self.media.export_paths(false), true);
        missing.retain(|clip| !small.iter().any(|one| one.asset == clip.asset));
        self.builtins.sending.clips = Some((now, missing.clone(), small.clone()));
        (missing, small)
    }

    /// Has the Export sheet offer a review link, and follow the edit and the
    /// links while it is open.
    pub(crate) fn look_for_links(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.session.as_ref().map(|session| session.project.clone()) else { return };
        let sheet = &mut self.builtins.sending;
        *sheet = Sheet {
            project,
            room: sheet.room.take(),
            wanted: sheet.wanted,
            to: sheet.to.take(),
            follows: sheet.follows,
            waits: sheet.waits,
            ..Default::default()
        };
        if let Some(open) = &self.published {
            let document = own_id(open).to_owned();
            links::look(&document, cx);
        }
        self.look_for_room(cx);
        self.show_links(cx);
        if std::mem::replace(&mut self.builtins.sending.follows, true) {
            return;
        }
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let open = this.update(cx, |v, cx| {
                    let open = v.builtins.windows.contains_key("export");
                    v.builtins.sending.follows = open;
                    if open {
                        v.show_links(cx);
                    }
                    open
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }
    fn look_for_room(&mut self, cx: &mut Context<Self>) {
        let Ok(Some(workspace)) = self.link_workspace(cx) else { return };
        let (id, this) = (workspace.id.clone(), cx.entity().downgrade());
        cx.defer(move |cx| {
            collab::run(cx, move |cloud| cloud.storage(&id).map(|room| (id, room.used + room.uploading >= room.limit)), move |answer, cx| {
                // Not known, the cloud says it when it is sent.
                let Ok((id, full)) = answer else { return };
                let _ = this.update(cx, |v, cx| {
                    v.builtins.sending.room = Some((id.to_string(), full));
                    v.show_links(cx);
                });
            });
        });
    }
    fn show_links(&mut self, cx: &App) {
        let shown = self.link_facts(cx);
        if self.builtins.sending.shown == shown {
            return;
        }
        // The sheet may still be starting: then it hears them the next time.
        let runtime = self.builtins.runtime.as_ref();
        if runtime.is_some_and(|runtime| runtime.observe_export_send(shown.clone()).is_ok()) {
            self.builtins.sending.shown = shown;
        }
    }

    /// A way out of what stands in the way.
    pub(crate) fn link_pressed(&mut self, action: &str, cx: &mut Context<Self>) {
        match action {
            "without" => self.builtins.sending.without = true,
            "small" => self.builtins.sending.small = true,
            "originals" => {
                let small = self.builtins.sending.clips.as_ref().map(|(_, _, small)| small.clone()).unwrap_or_default();
                self.get_originals(small.into_iter().map(|clip| clip.asset).collect(), cx);
                return self.close_export_sheet(cx);
            }
            "signIn" => {
                self.close_export_sheet(cx);
                return self.host.borrow().send_command("cloudSignIn", vec![]);
            }
            "workspace" => {
                let workspace = self.link_workspace(cx).ok().flatten();
                self.close_export_sheet(cx);
                if let Some(workspace) = workspace {
                    cx.defer(move |cx| collab::settings::show(workspace.id.to_string(), cx));
                }
                return;
            }
            "again" => cx.defer(collab::refresh),
            _ => self.builtins.sending.refused = None,
        }
        self.show_links(cx);
    }

    /// Send was pressed: the edit as it is now goes, whatever is done to it
    /// from here on.
    pub(crate) fn send_link(&mut self, input: &Value, cx: &mut Context<Self>) {
        if self.builtins.sending.waits {
            return;
        }
        self.builtins.sending.refused = None;
        if let Err(why) = self.freeze_link(input, cx) {
            self.builtins.sending.refused = Some(why);
        }
        self.show_links(cx);
    }
    fn freeze_link(&mut self, input: &Value, cx: &mut Context<Self>) -> Result<(), String> {
        let nothing = || "There’s nothing to send.".to_owned();
        let pressed: Pressed = serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
        let open = self.published.clone().ok_or_else(nothing)?;
        let comp = Comp::of(&open).ok_or_else(nothing)?;
        let workspace = match self.link_workspace(cx) {
            Ok(Some(workspace)) => workspace,
            Ok(None) => return Err("Powermove is still reading your workspaces. Try again in a moment.".into()),
            Err(why) => return Err(why["title"].as_str().unwrap_or_default().into()),
        };
        let size = Size::from(&pressed.size);
        if let Some((title, note)) = comp.problem(size, pressed.all) {
            return Err(format!("{title} {note}"));
        }
        let (document, id) = (own_id(&open).to_owned(), open.snapshot.render_comp());
        let new_id = || Uuid::random().map_err(|e| e.to_string());
        let chosen = pressed.to.as_ref().map(|to| {
            links_of(&document, &id, cx).into_iter().map(|(review, _)| review).find(|review| review.id == *to)
                .ok_or("That link isn’t there any more. Choose another.")
        });
        let (review, client, make) = match chosen.transpose()? {
            Some(review) => (review.id, review.client, None),
            None => {
                let new = new_link(&pressed, &document, &id, self.cloud_link().project, new_id()?)?;
                (new.id.clone(), new.client.clone(), Some((workspace.id, new)))
            }
        };
        let send = ToClient {
            account: account(cx).ok_or("Sign in first.")?,
            document,
            review: review.clone(),
            video: new_id()?,
            number: 0,
            client,
            stopped: None,
        };
        let (_, small) = self.clips_away(&open);
        let mut frozen = Frozen::of(self, open.clone(), comp.options(size, pressed.all));
        frozen.without_offline = self.builtins.sending.without;
        frozen.use_small(&small);
        let mut plan = frozen.plan()?;
        let (film, range) = film::for_page(&mut plan)?;
        let order = Order {
            review,
            make,
            video: NewVideo { id: send.video.clone(), film, commit: None, comp: id, range, done: pressed.done },
        };
        // Where its extensions draw layers themselves, only its window can.
        let overrides = self.extensions.overrides.as_ref().is_some_and(|all| all.jobs().epoch().is_some());
        let versions = self.versions();
        let author = Author::person(crate::cloud::shared_account(cx).map(|account| account.name).as_deref());
        let (Some(cloud), Some(queue)) = (collab::cloud(cx), queue(cx)) else { return Err("Sign in first.".into()) };
        self.builtins.sending.waits = true;
        let sheet = self.builtins.sending.project.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            // One that starts while extensions load waits for them, as an
            // export does.
            while frozen.resources.pending {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                match this.update(cx, |v, _| v.extensions.resources.clone()) {
                    Ok(now) => frozen.resources = now,
                    Err(_) => return,
                }
            }
            let (kept, asking) = (send.clone(), cloud.clone());
            let sent = async {
                let (record, order) = off(cx, move || {
                    let mut order = order;
                    // A project that was never saved has no history yet.
                    if let Some(versions) = versions {
                        let files = versions.files_of(&open);
                        let version = files.and_then(|files| {
                            let kept = versions.history().keep_sent(kept.video.as_str(), (*files).clone(), &author);
                            kept.map_err(|error| error.to_string())
                        });
                        match version {
                            Ok(version) => order.video.commit = Some(Sha1(version)),
                            Err(error) => eprintln!("a client's video has no version: {error}"),
                        }
                    }
                    frozen.fonts = crate::text_host::freeze_fonts(&open.snapshot).map_err(here)?;
                    let mut record = frozen.record().map_err(here)?;
                    record["overrides"] = overrides.into();
                    record["send"] = json!(order);
                    Ok((record, order))
                })
                .await?;
                let row = send.clone();
                let id = queue.run(move |queue| queue.add_send(record, row)).await.map_err(here)?;
                let told = match off(cx, move || tell(&asking, &order)).await {
                    Ok(review) => {
                        let url = review.url.clone();
                        took(id, &send.video, &queue, review, cx).await.map(|number| (number, url))
                    }
                    Err(error) => Err(error),
                };
                if told.is_err() {
                    let _ = queue.run(move |queue| queue.forget_send(id)).await;
                }
                told.map(|(number, url)| (id, ToClient { number, ..send }, url))
            }
            .await;
            cx.update(|cx| {
                if let Ok((id, send, url)) = &sent {
                    if let Some(url) = url {
                        cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                    }
                    if cx.global::<Going>().account.as_ref() == Some(&send.account) {
                        go(*id, send.clone(), Left::Draw, cx);
                    }
                }
                let _ = this.update(cx, |v, cx| v.link_sent(&sheet, sent, cx));
            });
        })
        .detach();
        Ok(())
    }
    fn link_sent(&mut self, project: &str, sent: Result<(u64, ToClient, Option<String>), Error>, cx: &mut Context<Self>) {
        self.builtins.sending.waits = false;
        match sent {
            Ok((_, send, _)) => {
                self.close_export_sheet(cx);
                self.note(format!("Link copied. V{} is on its way to {}.", send.number, send.client), cx);
            }
            Err(why) if self.builtins.sending.project == project => {
                self.builtins.sending.refused = Some(refusal(&why));
            }
            Err(_) => {}
        }
        self.show_links(cx);
    }
}
pub(super) fn refusal(why: &Error) -> String {
    match why.code() {
        Some("plan_required") => "The workspace’s plan has no review links any more.".into(),
        Some("storage_full") => "The workspace is out of cloud storage.".into(),
        Some("not_found") => "That link isn’t there any more.".into(),
        Some("limit_reached") => "This is as many links or videos as there can be.".into(),
        _ if *why == Error::Offline => "The cloud can’t be reached. Try again when you’re online.".into(),
        _ => collab::why(why),
    }
}
fn new_link(pressed: &Pressed, document: &str, comp: &str, project: Option<Uuid>, id: Uuid) -> Result<NewReview, String> {
    let within = |text: &str, most: usize| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(text).filter(|text| !text.is_empty() && text.chars().count() <= most)
    };
    let password = Some(pressed.password.trim()).filter(|password| !password.is_empty());
    if password.is_some_and(|password| !PASSWORD.contains(&password.chars().count())) {
        return Err("A password needs at least four characters.".into());
    }
    Ok(NewReview {
        id,
        document_id: document.into(),
        project_id: project,
        comp: comp.into(),
        client: within(&pressed.client, CLIENT).ok_or("Say who the link is for.")?,
        title: within(&pressed.title, TITLE).ok_or("Give the video a name.")?,
        password: password.map(str::to_owned),
        ends_at: pressed.ends.map(ends_at),
        download: pressed.download,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::{fake::Fake, fake_reviews::Scene};

    #[test]
    fn a_client_is_told_once_what_is_done() {
        let cloud = Fake::studio();
        cloud.reviews("approved", &Scene::default());
        let read = |path: String| cloud.answer("GET", &path, &Value::Null).unwrap()["items"].clone();
        let mut review = serde_json::from_value::<Vec<Review>>(read("/v2/reviews?documentId=P1".into())).unwrap().remove(0);
        let mut notes: Vec<ReviewNote> = serde_json::from_value(read(format!("/v2/reviews/{}/notes", review.id))).unwrap();
        notes[1].state = NoteState::Open;
        notes[3].text = String::new();
        let done = |review: &Review, notes: &[ReviewNote]| {
            let shown = offered(review, notes);
            assert_eq!((&shown["client"], &shown["next"]), (&json!("Alder"), &json!(3)));
            shown["done"].as_array().unwrap().iter().map(|note| note["text"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let shown = done(&review, &notes);
        assert_eq!((shown.len(), &*shown[2]), (3, "A drawing"));
        review.videos[1].done = vec![notes[0].id.clone()];
        assert_eq!(done(&review, &notes).len(), 2);
        // Taken back, nobody was told.
        review.videos[1].state = VideoState::Withdrawn;
        assert_eq!(done(&review, &notes).len(), 3);
    }
    #[test]
    fn a_new_link_is_what_was_typed_and_no_more() {
        let make = |change: Value| {
            let mut input = json!({"to": null, "client": " Alder ", "title": "Spring  Campaign", "size": "hd", "all": true, "password": "", "ends": null, "download": false, "done": []});
            for (key, value) in change.as_object().unwrap() {
                input[key] = value.clone();
            }
            new_link(&serde_json::from_value(input).unwrap(), "D", "C", None, Uuid::random().unwrap())
        };
        let new = make(json!({})).unwrap();
        assert_eq!((&*new.client, &*new.title, new.password, new.ends_at), ("Alder", "Spring Campaign", None, None));
        let new = make(json!({"password": "tulip", "ends": 7})).unwrap();
        assert!(new.password.as_deref() == Some("tulip") && new.ends_at.unwrap().ends_with('Z'));
        for (field, value) in [("client", "  "), ("password", "abc"), ("title", "")] {
            assert!(make(json!({ field: value })).is_err(), "{field}");
        }
    }
    #[test]
    fn a_workspace_that_takes_no_video_says_the_way_out() {
        let workspace = |change: Value| {
            let mut one = json!({"id": Uuid::random().unwrap(), "name": "Studio", "default": false, "role": "owner", "plan": "aero", "hosts": true,
                "takesMembers": true, "members": 2, "createdAt": "2026-12-01T09:30:00.000Z", "suspended": false, "proxiesOnly": false, "deletedAt": null, "goneAt": null});
            for (key, value) in change.as_object().unwrap() {
                one[key] = value.clone();
            }
            serde_json::from_value::<Workspace>(one).unwrap()
        };
        assert!(closed(&workspace(json!({})), false).is_none());
        let full = closed(&workspace(json!({})), true).unwrap();
        assert_eq!(full["actions"][0]["label"], "Manage Storage…");
        // Whoever can't change it isn't sent there.
        let theirs = closed(&workspace(json!({"hosts": false, "role": "member"})), false).unwrap();
        assert_eq!((theirs["note"].as_str().unwrap(), &theirs["actions"]), ("Ask an owner of Studio to get it.", &json!([])));
    }
}
