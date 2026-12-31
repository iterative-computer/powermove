//! A client's comments in the editor. The switch in the viewer's header turns
//! to the review link, the very video they watched ([`super::flip`]), with
//! what they drew on its picture and their comments at their moments on the
//! timeline ([`super::pins`]). The one that is open is a sheet of glass over
//! the picture ([`NoteCard`]), which comes along to the editor's own edit and
//! says nothing there about where in it the comment would be.
use super::{fix::{self, Agent, Fix}, flip::{self, Flip, Picture}, links, sending::{self, Sending, Stage}, stand_in, veil::veil};
use crate::{collab, comments::CommentsSurface, session::Controller, takes_panel::document_id};
use gpui::{prelude::*, *};
use pm_cloud_client::wire::{Uuid, reviews::{May, NoteState, Review, ReviewNote, ReviewVideo, Visitor}};
use pm_protocol::clock::TransportCommand;
use pm_design::{Tokens, motion::{Animated, Clock, POINT_PRECISION, Spring}};
use pm_shell::avatar::{Avatar, Person};
use pm_shell::note_card::{Act, Button, Card, Foot, Lead, Mark, NoteCard, PEN, Seen};
use pm_shell::note_switch::{NoteSwitch, Row, Turned};
use std::{cell::Cell, collections::BTreeSet, rc::Rc, time::{Duration, Instant}};

/// What somebody drew shows while the video is this near it (seconds).
const NEAR: f64 = 0.5;
/// How long their hand takes to draw it again.
const DRAWS: Duration = Duration::from_millis(450);
/// So long the picture is looked at first.
const LOOKS: Duration = Duration::from_millis(160);
const LINE: f32 = 4.;
/// As high as the card gets: more than fits scrolls in it.
const MOST: f32 = 340.;
/// Lower than this it says too little.
const LEAST: f32 = 200.;

/// What a button of the card does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Dismiss,
    /// To one's own edit, to see to it oneself.
    Fix,
    Agent,
    Stop,
    Done,
    Refuse,
    Keep,
    See,
    Reopen,
    Send,
    /// The new video, which stopped on its way.
    Again,
}
/// What there is to look at, as it is now.
pub struct Now {
    pub review: Review,
    pub video: ReviewVideo,
    /// The video's, by where they are in it: first those about all of it.
    pub notes: Vec<ReviewNote>,
    /// The link is looked at.
    pub flip: Option<Flip>,
    /// Every link of this composition that has a video.
    pub links: Vec<Review>,
}
impl Now {
    fn sends(&self) -> bool {
        self.review.may == May::Send
    }
    /// The client is at an older video than their last.
    fn newest(&self) -> bool {
        links::seen(&self.review).first().is_some_and(|newest| newest.id == self.video.id)
    }
    fn next_number(&self) -> u32 {
        self.review.videos.iter().map(|video| video.number).max().unwrap_or(0) + 1
    }
    pub fn seconds(&self, note: &ReviewNote) -> Option<f64> {
        Some(self.video.film.frame_rate.seconds(note.frame?))
    }
}

pub struct ClientNotes {
    editor: WeakEntity<Controller>,
    host: Rc<dyn crate::gizmo::Host>,
    /// The editor's own comments, which belong to their own edit.
    own: Entity<CommentsSurface>,
    tokens: Tokens,
    /// What was looked at last, and the newest video there was then: a newer
    /// one is what is looked at next.
    review: Option<Uuid>,
    video: Option<Uuid>,
    newest: Option<Uuid>,
    open: Option<Uuid>,
    /// All is seen to: what the client will be told.
    ending: bool,
    card: Option<(Entity<NoteCard>, Subscription)>,
    does: Vec<Do>,
    others: Vec<Agent>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where the card stands, in the viewer: which corner, or where a hand
    /// put it.
    place: Animated<2>,
    corner: usize,
    placed: Option<[f32; 2]>,
    held: bool,
    /// The viewer's size it stood in: in another it looks for its place anew.
    room: [f32; 2],
    clock: Clock,
    /// When the open one's drawing began to be drawn again.
    draws: Option<(Uuid, Instant)>,
    /// Whose result was gone to.
    shown: Option<Uuid>,
    /// Where the editor's own edit was left standing for the open one. Once
    /// they went on from there, a result doesn't fetch them back.
    stood: Option<f64>,
    /// The one whose fix is being kept.
    keeps: Option<Uuid>,
    /// Those of an earlier video that were unticked here, to be ticked again.
    unticked: BTreeSet<Uuid>,
    /// The video that was fetched before it is looked at.
    ahead: Option<Uuid>,
}
pub(super) fn person(of: &Visitor) -> Person {
    let Visitor { name, face, colour, .. } = of;
    Person { name: name.clone(), avatar: Avatar::Face { face: face.clone(), colour: colour.clone() } }
}
/// Where in the video a comment is, as the client's page has it: `0:02`.
pub fn moment(seconds: f64) -> String {
    let s = (seconds + 0.001).max(0.) as u64;
    let (hours, minutes, seconds) = (s / 3600, s / 60 % 60, s % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// Stands still at `seconds` of the editor's own edit.
fn stand_at(v: &mut Controller, seconds: f64, cx: &mut Context<Controller>) {
    if let Some(viewer) = &v.viewer && v.playing() {
        let _ = viewer.command(TransportCommand::Pause);
    }
    v.seek(seconds);
    cx.notify();
}

/// The links with a video of the composition that is looked at: the open one,
/// or the one the client's video was made of.
fn sent(editor: &Controller, flip: Option<&Flip>, cx: &App) -> Vec<Review> {
    let Some(published) = editor.published.as_deref() else { return vec![] };
    let looked_at = flip.and_then(|flip| links::review(&flip.review, cx)).map(|review| review.comp);
    let Some(comp) = looked_at.or_else(|| published.snapshot.open_comp().map(|comp| comp.to_string())) else { return vec![] };
    let mut links = document_id(published).map(|document| links::of(&document, cx)).unwrap_or_default();
    links.retain(|review| review.comp == comp && !links::seen(review).is_empty());
    links
}
/// Whether the open composition was sent to a client.
pub fn linked(editor: &Controller, cx: &App) -> bool {
    !sent(editor, flip::state(editor).as_ref(), cx).is_empty()
}

/// The video that was sent last.
fn newest(links: &[Review]) -> Option<Uuid> {
    links.iter().flat_map(links::seen).max_by_key(|video| video.at.0).map(|video| video.id.clone())
}

impl ClientNotes {
    pub fn new(editor: WeakEntity<Controller>, host: Rc<dyn crate::gizmo::Host>, own: Entity<CommentsSurface>, tokens: Tokens, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<links::Links>(|s, cx| {
            s.hear(cx);
            s.look_ahead(cx);
            cx.notify();
        }).detach();
        cx.observe_global::<collab::Collab>(|s, cx| s.hear(cx)).detach();
        cx.observe_global::<fix::Fixes>(|_, cx| cx.notify()).detach();
        cx.observe_global::<sending::Going>(|s, cx| if s.ending { cx.notify() }).detach();
        Self {
            editor, host, own, tokens, review: None, video: None, newest: None, open: None, ending: false, card: None, does: vec![], others: vec![],
            bounds: Default::default(), place: Animated::new([0.; 2], Spring::SNAP, POINT_PRECISION), corner: 0, placed: None, held: false, room: [0.; 2],
            clock: Clock::default(), draws: None, shown: None, stood: None, keeps: None, unticked: BTreeSet::new(), ahead: None,
        }
    }
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    pub fn open(&self) -> Option<&Uuid> {
        self.open.as_ref()
    }
    /// `None` where the composition has no link with a video.
    pub fn now(&self, cx: &App) -> Option<Now> {
        self.of(self.editor.upgrade()?.read(cx), cx)
    }
    fn of(&self, editor: &Controller, cx: &App) -> Option<Now> {
        let flip = flip::state(editor);
        let links = sent(editor, flip.as_ref(), cx);
        let last = || self.review.as_ref().zip(self.video.as_ref()).filter(|_| self.newest == newest(&links));
        let looked_at = flip.as_ref().map(|flip| (&flip.review, &flip.video)).or_else(last);
        let all = || links.iter().flat_map(|review| links::seen(review).into_iter().map(move |video| (review, video)));
        // One where a comment waits, before one where none does.
        let waits = |(review, video): &(&Review, &ReviewVideo)| fix::notes(&review.id, cx).iter().any(|note| note.video_id == video.id && note.state == NoteState::Open);
        let (review, video) = all().find(|(review, video)| looked_at == Some((&review.id, &video.id))).or_else(|| all().find(waits)).or_else(|| all().next())?;
        let (review, video) = (review.clone(), video.clone());
        let mut notes = fix::notes(&review.id, cx);
        notes.retain(|note| note.video_id == video.id);
        notes.sort_by_key(|note| (note.frame, note.at.0));
        Some(Now { review, video, notes, flip, links })
    }
    /// Whether the frame of `note` is what the viewer shows, or is about to:
    /// the client's video, or the note's own picture where there is none.
    fn pictured(now: &Now, note: &ReviewNote, cx: &mut App) -> bool {
        let Some(flip) = &now.flip else { return false };
        flip.picture == Picture::There || note.frame == Some(flip.frame) && links::still(&now.review.id, note, cx).is_some()
    }
    /// Has the video somebody waits on be there before it is asked for.
    fn look_ahead(&mut self, cx: &mut Context<Self>) {
        let Some(now) = self.now(cx) else { return };
        if self.ahead.as_ref() == Some(&now.video.id) || now.notes.iter().all(|note| note.state != NoteState::Open) {
            return;
        }
        self.ahead = Some(now.video.id.clone());
        let editor = self.editor.clone();
        cx.defer(move |cx| drop(editor.update(cx, |v, cx| flip::fetch_ahead(v, &now.review, &now.video, cx))));
    }
    /// Says once that a client wrote, and has stopped for now.
    fn hear(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.editor.upgrade().and_then(|editor| document_id(editor.read(cx).published.as_deref()?)) else { return };
        let Some(lists) = collab::lists(cx) else { return };
        let of = |notice: &&pm_cloud_client::wire::people::Notice| {
            notice.kind == "review_round" && notice.read_at.is_none() && notice.detail.review.as_ref().is_some_and(|round| round.document_id == document)
        };
        let mut rounds: Vec<_> = lists.notices.iter().filter(of).filter_map(|notice| Some((notice.created_at.0, notice.id.clone(), notice.detail.review.clone()?))).collect();
        rounds.sort_by_key(|(at, ..)| *at);
        // Of several there were meanwhile, the last.
        let mut news = None;
        for (_, notice, round) in rounds {
            if links::is_news(&document, &notice, cx) {
                news = Some(round);
            }
        }
        let Some(round) = news else { return };
        let (says, this) = (collab::notices::round(&round), cx.entity().downgrade());
        let editor = self.editor.clone();
        cx.defer(move |cx| {
            let _ = editor.update(cx, |v, cx| {
                v.action_toast = Some(cx.new(|cx| crate::action_toast::ToastView::closable(says, ("Show", move |cx: &mut App| {
                    let _ = this.update(cx, |s, cx| s.look(Some((&round.id, &round.video_id)), cx));
                }), |_| {}, cx)));
                cx.notify();
            });
        });
    }
    /// Turns to what the client saw, at the comment that is open or the first
    /// one nobody saw to: to `of`, a link and its video, or the last looked at.
    pub fn look(&mut self, of: Option<(&Uuid, &Uuid)>, cx: &mut Context<Self>) {
        self.put_away(cx);
        self.shown = None;
        if let Some((review, video)) = of
            && self.video.replace(video.clone()).as_ref() != Some(video)
        {
            self.review = Some(review.clone());
            self.open = None;
        }
        // The one that is looked at now is another.
        let Some(now) = self.at(of, cx) else { return };
        self.ending = false;
        let kept = now.notes.iter().position(|note| Some(&note.id) == self.open.as_ref());
        let note = kept.map(|at| &now.notes[at]).or_else(|| now.notes.iter().find(|note| note.state == NoteState::Open));
        self.open = note.map(|note| note.id.clone());
        self.ending = note.is_none() && !now.notes.is_empty() && now.newest() && now.sends();
        (self.review, self.video) = (Some(now.review.id.clone()), Some(now.video.id.clone()));
        self.newest = newest(&now.links);
        let frame = note.and_then(|note| note.frame);
        self.settle_down();
        self.draws = None;
        let _ = self.editor.update(cx, |v, cx| {
            v.action_toast = None;
            flip::enter(v, &now.review, &now.video, frame, cx);
        });
        cx.notify();
    }
    /// What there is, once `of` is looked at.
    fn at(&self, of: Option<(&Uuid, &Uuid)>, cx: &App) -> Option<Now> {
        let mut now = self.now(cx)?;
        if let Some((review, video)) = of {
            now.review = links::review(review, cx)?;
            now.video = links::seen(&now.review).into_iter().find(|one| one.id == *video)?.clone();
            now.notes = fix::notes(review, cx);
            now.notes.retain(|note| note.video_id == *video);
            now.notes.sort_by_key(|note| (note.frame, note.at.0));
        }
        Some(now)
    }
    /// Back to the editor's own edit, just as it was left, or to a moment of it.
    fn back(&mut self, to: Option<f64>, cx: &mut Context<Self>) {
        if self.now(cx).is_none_or(|now| now.flip.is_none()) {
            return;
        }
        self.ending = false;
        self.stood = None;
        self.settle_down();
        let _ = self.editor.update(cx, |v, cx| flip::leave_to(v, to, cx));
        cx.notify();
    }
    /// The same, to where `note` is, or was.
    fn back_to(&mut self, now: &Now, note: &Uuid, cx: &mut Context<Self>) {
        let frame = now.notes.iter().find(|one| one.id == *note).and_then(|note| note.frame);
        self.back(frame.map(|frame| flip::moment(&now.video, frame)), cx);
        self.open_note(note, cx);
    }
    pub fn turn(&mut self, cx: &mut Context<Self>) {
        match self.now(cx) {
            Some(now) if now.flip.is_some() => self.back(None, cx),
            Some(_) => self.look(None, cx),
            None => {}
        }
    }
    /// It goes back to its corner.
    fn settle_down(&mut self) {
        self.placed = None;
    }
    pub fn open_note(&mut self, id: &Uuid, cx: &mut Context<Self>) {
        let Some(now) = self.now(cx) else { return };
        let Some(note) = now.notes.iter().find(|note| note.id == *id) else { return };
        if self.open.as_ref() != Some(id) {
            self.put_away(cx);
            (self.draws, self.shown) = (None, None);
            self.open = Some(id.clone());
        }
        self.ending = false;
        // In the editor's own edit it is there, or near where it was.
        if let Some(frame) = note.frame {
            let at = flip::moment(&now.video, frame);
            let _ = self.editor.update(cx, |v, cx| if now.flip.is_some() { flip::go(v, frame, cx) } else { stand_at(v, at, cx) });
            self.stood = Some(at);
        }
        cx.notify();
    }
    /// The one before (-1) or after it; the first, where none is open.
    pub fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(now) = self.now(cx).filter(|now| !now.notes.is_empty()) else { return };
        let all = now.notes.len() as isize;
        let at = now.notes.iter().position(|note| Some(&note.id) == self.open.as_ref());
        let next = at.map_or(if by < 0 { all - 1 } else { 0 }, |at| (at as isize + by).rem_euclid(all));
        self.open_note(&now.notes[next as usize].id.clone(), cx);
    }
    /// Whether there is a card.
    pub fn shows(&self) -> bool {
        self.open.is_some() || self.ending
    }
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.put_away(cx);
        self.shown = None;
        (self.open, self.ending) = (None, false);
        cx.notify();
    }
    fn say(&self, now: &Now, note: &Uuid, state: NoteState, cx: &mut Context<Self>) {
        if state == NoteState::Done {
            fix::by_hand(note, cx);
        }
        let editor = self.editor.clone();
        links::see_to(&now.review.id, note, state, None, cx, move |why, cx| {
            let _ = editor.update(cx, |v, cx| v.note(why, cx));
        });
    }
    /// The editor's word on the open one, and on to the next.
    pub fn settle(&mut self, state: NoteState, cx: &mut Context<Self>) {
        let Some(now) = self.now(cx).filter(Now::sends) else { return };
        let Some(at) = now.notes.iter().position(|note| Some(&note.id) == self.open.as_ref()) else { return };
        self.say(&now, &now.notes[at].id, state, cx);
        self.go_on(&now, at, cx);
    }
    /// To the next one that waits, or to the end.
    fn go_on(&mut self, now: &Now, at: usize, cx: &mut Context<Self>) {
        let next = now.notes.iter().enumerate().cycle().skip(at + 1).take(now.notes.len() - 1).find(|(_, note)| note.state == NoteState::Open);
        match next {
            Some((_, next)) => self.open_note(&next.id.clone(), cx),
            None => {
                self.put_away(cx);
                self.open = None;
                self.ending = now.newest();
            }
        }
        cx.notify();
    }
    /// To where the agent's work is to be seen, with it in the edit.
    fn show_result(&mut self, note: &Uuid, cx: &mut Context<Self>) {
        let Some(Fix::Ready { at, .. } | Fix::Nothing { at, .. }) = fix::state(note, cx) else { return };
        self.shown = Some(note.clone());
        let _ = self.editor.update(cx, |v, cx| {
            if let Some(at) = at {
                stand_at(v, at, cx);
            }
            fix::show(v, note, true, cx);
        });
    }
    /// The edit is shown without the open one's fix again.
    fn put_away(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open.clone() && matches!(fix::state(&open, cx), Some(Fix::Ready { after: true, .. })) {
            let _ = self.editor.update(cx, |v, cx| fix::show(v, &open, false, cx));
        }
    }
    /// The agent works on the editor's own edit, so that is where it goes.
    fn fix(&mut self, agent: usize, cx: &mut Context<Self>) {
        let (Some(now), Some(open)) = (self.now(cx), self.open.clone()) else { return };
        let Some(agent) = stand_in::agents(cx).into_iter().nth(agent) else { return };
        self.back_to(&now, &open, cx);
        self.shown = None;
        let _ = self.editor.update(cx, |v, cx| stand_in::start(v, &now.review.id, &open, &agent, cx));
        cx.notify();
    }
    /// What the client will be shown as done with the next video, and what of
    /// it they won't: these, and any of an earlier video they weren't told yet.
    fn ends(&self, now: &Now, cx: &App) -> Vec<ReviewNote> {
        let told = links::told(&now.review);
        let mut all = fix::notes(&now.review.id, cx);
        all.retain(|note| !told.contains(&note.id) && (note.state == NoteState::Done || note.video_id == now.video.id || self.unticked.contains(&note.id)));
        let number = |of: &Uuid| now.review.videos.iter().find(|video| video.id == *of).map(|video| video.number);
        all.sort_by_key(|note| (number(&note.video_id), note.frame, note.at.0));
        all
    }
    /// The next video for this client, on its way from this Mac.
    fn new_one(&self, now: &Now, cx: &App) -> Option<Sending> {
        let document = document_id(self.editor.upgrade()?.read(cx).published.as_deref()?)?;
        sending::under_way(&document, cx).into_iter().rfind(|sending| sending.review == now.review.id)
    }
    /// What stands on the card, and what its buttons do.
    fn says(&self, now: &Now, cx: &mut Context<Self>) -> Option<(Card, Vec<Do>)> {
        let agents = stand_in::agents(cx);
        let by = agents.first().map_or("Agent", |agent| agent.name.as_str()).to_owned();
        let name = |what: Do| match what {
            Do::Dismiss => "Dismiss".to_owned(),
            Do::Fix => "Fix".into(),
            Do::Agent => format!("Fix with {by}"),
            Do::Stop => "Stop".into(),
            Do::Done => "Done".into(),
            Do::Refuse => "Don’t Keep".into(),
            Do::Keep => "Keep".into(),
            Do::See => "See in Mine".into(),
            Do::Reopen => "Reopen".into(),
            Do::Send => format!("Send V{}…", now.next_number()),
            Do::Again => "Try Again".into(),
        };
        let buttons = |all: &[(Do, bool)]| all.iter().map(|(what, leads)| Button {
            title: name(*what),
            leads: *leads,
            or: match what { Do::Fix => "Done", Do::Done => "Fix", _ => "" },
            others: if *what == Do::Agent { agents.iter().skip(1).map(|agent| name_of(agent)).collect() } else { vec![] },
        }).collect::<Vec<_>>();
        let does = |all: &[(Do, bool)]| all.iter().map(|(what, _)| *what).collect::<Vec<_>>();
        if self.ending {
            let (all, detail) = match self.new_one(now, cx) {
                None => (vec![(Do::Send, true)], format!("{} sees these with V{}", now.review.client, now.next_number())),
                Some(Sending { number, stage: Stage::Stopped(_), .. }) => (vec![(Do::Again, true)], format!("V{number} wasn’t sent")),
                Some(sending) => (vec![], format!("V{} is on its way", sending.number)),
            };
            let foot = Foot { buttons: buttons(&all), ..Foot::default() };
            return Some((Card {
                lead: Lead::Check,
                title: "All done".into(),
                detail,
                closes: true,
                ticks: self.ends(now, cx).into_iter().map(|note| (if note.text.is_empty() { "A drawing".into() } else { note.text }, note.state == NoteState::Done)).collect(),
                foot,
                ..Card::default()
            }, does(&all)));
        }
        let at = now.notes.iter().position(|note| Some(&note.id) == self.open.as_ref())?;
        let note = &now.notes[at];
        let theirs = now.flip.is_some();
        // The next ones' pictures are here before they are.
        for near in [at + 1, at + now.notes.len() - 1] {
            links::still(&now.review.id, &now.notes[near % now.notes.len()], cx);
        }
        let fix = fix::state(&note.id, cx).filter(|_| now.sends());
        let place = now.seconds(note).map_or("Whole Video".to_owned(), moment);
        let sees = now.flip.as_ref().is_some_and(|flip| flip.picture == Picture::Loading) || Self::pictured(now, note, cx);
        // Once there is a result, that is what is looked at.
        let result = matches!(fix, Some(Fix::Ready { .. }));
        let seen = if sees || result || note.frame.is_none() { None } else { links::still(&now.review.id, note, cx) };
        let film = &now.video.film;
        let mut foot = Foot::default();
        let all: Vec<(Do, bool)> = match &fix {
            _ if !now.sends() => vec![],
            Some(Fix::Works) => {
                foot.works = Some(by.clone());
                vec![(Do::Stop, false)]
            }
            Some(Fix::Ready { says, changes, after, .. }) => {
                (foot.says, foot.changes) = (says.clone(), changes.clone());
                if theirs {
                    vec![(Do::See, true)]
                } else {
                    foot.after = Some(*after || self.keeps.as_ref() == Some(&note.id));
                    vec![(Do::Refuse, false), (Do::Keep, true)]
                }
            }
            Some(Fix::Nothing { says, .. }) if note.state == NoteState::Open => {
                foot.says = says.clone();
                vec![(Do::Dismiss, false), (Do::Done, true)]
            }
            _ if note.state != NoteState::Open => vec![(Do::Reopen, false)],
            other => {
                if let Some(Fix::Failed { says }) = other {
                    foot.says = says.clone();
                }
                // In the link there is nothing to be done with, so one goes to
                // where it is; there it is said that it is done.
                let own = if theirs { Do::Fix } else { Do::Done };
                if agents.is_empty() { vec![(Do::Dismiss, false), (own, true)] } else { vec![(Do::Dismiss, false), (own, false), (Do::Agent, true)] }
            }
        };
        foot.buttons = buttons(&all);
        Some((Card {
            lead: Lead::Face(person(&note.by), match note.state {
                NoteState::Open => Mark::None,
                NoteState::Done => Mark::Done,
                NoteState::Dismissed => Mark::Dismissed,
            }),
            title: if note.by.name.is_empty() { "Someone".into() } else { note.by.name.clone() },
            // Beside one's own edit it is said whose time that is.
            detail: if theirs { place } else { format!("V{} · {place}", now.video.number) },
            count: Some((at + 1, now.notes.len())),
            closes: true,
            seen: seen.map(|picture| Seen { picture, ratio: f64::from(film.width) / f64::from(film.height.max(1)), ink: note.ink.clone() }),
            text: note.text.clone(),
            replies: note.replies.iter().map(|reply| (person(&reply.by), reply.text.clone())).collect(),
            ticks: vec![],
            foot,
        }, does(&all)))
    }
    fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Back => self.step(-1, cx),
            Act::Next => self.step(1, cx),
            Act::Close => self.close(cx),
            Act::Picture => self.look(None, cx),
            Act::Side(after) => {
                let Some(open) = self.open.clone() else { return };
                if after && self.shown.as_ref() != Some(&open) {
                    self.show_result(&open, cx);
                } else {
                    let _ = self.editor.update(cx, |v, cx| fix::show(v, &open, after, cx));
                }
            }
            Act::Tick(n) => {
                let Some(now) = self.now(cx) else { return };
                if let Some(note) = self.ends(&now, cx).get(n) {
                    self.unticked.insert(note.id.clone());
                    self.say(&now, &note.id, if note.state == NoteState::Done { NoteState::Dismissed } else { NoteState::Done }, cx);
                }
            }
            Act::Moved(x, y) => {
                let at = self.placed.unwrap_or(self.place.value);
                self.placed = Some([at[0] + x, at[1] + y]);
                self.held = true;
                cx.notify();
            }
            Act::Placed => self.held = false,
            Act::Gone => {
                self.card = None;
                self.settle_down();
                cx.notify();
            }
            Act::Other(n) => self.fix(n + 1, cx),
            Act::Button(n) => {
                let Some(what) = self.does.get(n).copied() else { return };
                self.press(what, window, cx);
            }
        }
    }
    fn press(&mut self, what: Do, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(now), open) = (self.now(cx), self.open.clone()) else { return };
        if what == Do::Send {
            self.close(cx);
            let _ = self.editor.update(cx, |v, cx| sending::open(v, Some(now.review.id), window, cx));
            return;
        }
        if what == Do::Again {
            if let Some(sending) = self.new_one(&now, cx) {
                sending::again(&sending.video, cx);
            }
            return;
        }
        let Some(open) = open else { return };
        match what {
            Do::Dismiss => self.settle(NoteState::Dismissed, cx),
            Do::Done => self.settle(NoteState::Done, cx),
            Do::Reopen => self.say(&now, &open, NoteState::Open, cx),
            Do::Fix => self.back_to(&now, &open, cx),
            Do::Agent => self.fix(0, cx),
            Do::Stop => fix::stop(&open, cx),
            Do::Refuse => drop(self.editor.update(cx, |v, cx| fix::refuse(v, &open, cx))),
            Do::Keep => {
                self.keeps = Some(open.clone());
                let _ = self.editor.update(cx, |v, cx| fix::keep(v, &open, cx));
            }
            Do::See => {
                let at = match fix::state(&open, cx) {
                    Some(Fix::Ready { at, .. }) => at,
                    _ => None,
                };
                self.back(at, cx);
                self.show_result(&open, cx);
            }
            Do::Send | Do::Again => {}
        }
        cx.notify();
    }
    /// For checks: presses what is called so on the card, and says what is.
    #[cfg(debug_assertions)]
    pub fn pressed(&self, name: &str, cx: &App) -> Vec<String> {
        self.card.as_ref().map(|(card, _)| card.read(cx).pressed(name)).unwrap_or_default()
    }
    /// The card, with what there is to say on it.
    fn the_card(&mut self, now: &Now, room: (f32, f32), window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<NoteCard>> {
        let shows = !now.flip.as_ref().is_some_and(|flip| flip.plays);
        let said = if shows { self.says(now, cx) } else { None };
        if let Some((card, does)) = said {
            self.does = does;
            let first = self.card.is_none();
            if first {
                let card = cx.new(|cx| NoteCard::new(window, cx));
                let pressed = cx.subscribe_in(&card, window, |s: &mut Self, _, act: &Act, window, cx| s.act(*act, window, cx));
                self.card = Some((card, pressed));
            }
            let t = self.tokens.clone();
            self.card.as_ref()?.0.update(cx, |shown, cx| {
                shown.show(card, room, &t);
                shown.open(true);
                cx.notify();
            });
        } else if let Some((card, _)) = &self.card {
            card.update(cx, |card, cx| {
                card.open(false);
                cx.notify();
            });
        }
        self.card.as_ref().map(|(card, _)| card.clone())
    }
}
/// How high the card may be: in the picture, with a good part of that to be
/// seen, and with no room beside what they drew no higher than over or under it.
fn most(picture: [f32; 4], view: [f32; 2], wide: f32, ink: Option<[f32; 4]>, gap: f32) -> f32 {
    let [_, y, _, h] = picture;
    let high = if h >= 240. { h.min(view[1]) - 2. * gap } else { view[1] - 2. * gap }.min(MOST);
    match ink {
        Some([l, t, r, b]) if l.max(view[0] - r) < wide + 2. * gap => high.min(((t - y.max(0.)).max((y + h).min(view[1]) - b) - gap).max(LEAST)),
        _ => high,
    }
}
/// The corner of the picture where a card `size` large covers least of `ink`,
/// and best nothing of the picture. Where the viewer is empty beside a tall
/// picture, or under a wide one, it goes out there as far as there is room. It
/// stays in the one it is in (`corner`) where another is no better.
fn stands(picture: [f32; 4], view: [f32; 2], size: [f32; 2], ink: Option<[f32; 4]>, corner: usize, gap: f32) -> (usize, [f32; 2]) {
    let [x, y, w, h] = picture;
    let least = |at: f32, room: f32, own: f32| at.min(room - own - gap).max(gap);
    // Out by less than this it would only stand across the picture's edge.
    let out = |empty: f32, own: f32| empty >= own * 0.4;
    let after = |from: f32, long: f32, room: f32, own: f32| {
        if out(room - from - long, own) { (from + long + gap).min(room - gap - own) } else { from + long - gap - own }
    };
    let right = after(x, w, view[0], size[0]);
    let left = if out(x, size[0]) { (x - gap - size[0]).max(gap) } else { x + gap };
    let under = after(y, h, view[1], size[1]);
    let corners = [[right, y + gap], [left, y + gap], [right, under], [left, under]]
        .map(|[x, y]| [least(x, view[0], size[0]), least(y, view[1], size[1])]);
    let covers = |at: [f32; 2], [l, t, r, b]: [f32; 4]| {
        let side = |from: f32, own: f32, l: f32, r: f32| ((from + own).min(r) - from.max(l)).max(0.);
        side(at[0], size[0], l, r) * side(at[1], size[1], t, b)
    };
    let cost = |n: usize| {
        let clear = covers(corners[n], [x, y, x + w, y + h]) == 0.;
        ink.map_or(0., |ink| covers(corners[n], ink)) + if clear { 0. } else { 10. } + if n == corner { 0. } else { 1. + n as f32 * 0.1 }
    };
    let best = (0..4).min_by(|a, b| cost(*a).total_cmp(&cost(*b))).unwrap_or(0);
    (best, corners[best])
}
fn name_of(agent: &Agent) -> String {
    format!("Fix with {}", agent.name)
}
/// The box round `ink`, in the picture's own points, with room for the line.
fn bounds_of(ink: &[Vec<Point<Pixels>>]) -> Option<[f32; 4]> {
    let mut all = ink.iter().flatten().map(|at| [f32::from(at.x), f32::from(at.y)]);
    let first = all.next()?;
    let [l, t, r, b] = all.fold([first[0], first[1], first[0], first[1]], |[l, t, r, b], [x, y]| [l.min(x), t.min(y), r.max(x), b.max(y)]);
    Some([l - 12., t - 12., r + 12., b + 12.])
}
/// What a hand drew, as far as it got: `there` of all its way. A soft edge
/// keeps it apart from a picture of its own colour.
pub(super) fn paint(strokes: Vec<Vec<Point<Pixels>>>, there: f32, line: f32, alpha: f32) -> AnyElement {
    canvas(|_, _, _| (), move |bounds, _, window, _| {
        stroke(&strokes, there, bounds.origin, line * 1.6, pm_shell::kit::ink(0, 0.22 * alpha), window);
        stroke(&strokes, there, bounds.origin, line, pm_shell::kit::ink(PEN, alpha), window);
    }).absolute().inset_0().into_any_element()
}
fn stroke(strokes: &[Vec<Point<Pixels>>], there: f32, from: Point<Pixels>, line: f32, ink: Rgba, window: &mut Window) {
    let far = |a: &Point<Pixels>, b: &Point<Pixels>| f32::from(b.x - a.x).hypot(f32::from(b.y - a.y));
    // A tap takes as long as a short line.
    let long = |stroke: &Vec<Point<Pixels>>| stroke.windows(2).map(|two| far(&two[0], &two[1])).sum::<f32>().max(24.);
    let mut left = strokes.iter().map(long).sum::<f32>() * there;
    for stroke in strokes {
        if left <= 0. {
            break;
        }
        let own = long(stroke);
        if let [tap] = stroke.as_slice() {
            let r = line * 1.6 * (left / own).min(1.);
            window.paint_quad(quad(Bounds::centered_at(from + *tap, size(px(2. * r), px(2. * r))), px(r), ink, px(0.), ink, Default::default()));
            left -= own;
            continue;
        }
        let mut path = PathBuilder::stroke(px(line));
        let mut room = left;
        path.move_to(from + stroke[0]);
        for (n, two) in stroke.windows(2).enumerate() {
            let step = far(&two[0], &two[1]);
            if step >= room {
                let part = if step > 0. { room / step } else { 0. };
                path.line_to(from + two[0] + (two[1] - two[0]) * part);
                break;
            }
            room -= step;
            // Round where the hand's points are apart: through their middles.
            match stroke.get(n + 2) {
                Some(next) => path.curve_to(from + (two[1] + *next) * 0.5, from + two[1]),
                None => path.line_to(from + two[1]),
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
        left -= own;
    }
}
impl Render for ClientNotes {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(editor) = self.editor.upgrade() {
            self.tokens = editor.read(cx).host.borrow().tokens.clone();
        }
        let t = self.tokens.clone();
        let (cell, this) = (self.bounds.clone(), cx.entity().downgrade());
        let measures = this.clone();
        let place = canvas(move |bounds, _, cx| {
            if cell.replace(bounds) != bounds {
                cx.defer(move |cx| drop(measures.update(cx, |_, cx| cx.notify())));
            }
        }, |_, _, _, _| {}).absolute().inset_0();
        let now = self.now(cx);
        let theirs = now.as_ref().is_some_and(|now| now.flip.is_some());
        let root = div().id("client-notes").size_full().relative().overflow_hidden().font_family(pm_design::TEXT_FONT).child(place)
            .children((!theirs).then(|| self.own.clone()));
        let bounds = self.bounds.get();
        let Some((now, frame)) = now.zip(self.host.frame(bounds, cx)).filter(|_| bounds.size.width > px(0.)) else {
            self.card = None;
            return root;
        };
        // The result of a fix is looked at where it is.
        let looks = || self.editor.upgrade().zip(self.stood).is_some_and(|(editor, stood)| (editor.read(cx).sought() - stood).abs() < 0.02);
        if !theirs && let Some(open) = self.open.clone() && self.shown.as_ref() != Some(&open)
            && matches!(fix::state(&open, cx), Some(Fix::Ready { .. } | Fix::Nothing { .. })) && looks()
        {
            self.shown = Some(open.clone());
            cx.defer(move |cx| drop(this.update(cx, |s, cx| s.show_result(&open, cx))));
        }
        // Kept, it is done, and the next one's turn.
        if let Some(at) = self.keeps.as_ref().and_then(|keeps| now.notes.iter().position(|note| note.id == *keeps)) {
            let kept = now.notes[at].state == NoteState::Done;
            if kept || matches!(fix::state(&now.notes[at].id, cx), Some(Fix::Failed { .. })) {
                self.keeps = None;
            }
            if kept && self.open.as_ref() == Some(&now.notes[at].id) {
                self.go_on(&now, at, cx);
            }
        }
        let from = frame.origin - bounds.origin;
        let picture = [f32::from(from.x), f32::from(from.y), (frame.size[0] * frame.scale) as f32, (frame.size[1] * frame.scale) as f32];
        let on = |note: &ReviewNote| -> Vec<Vec<Point<Pixels>>> {
            note.ink.iter().map(|stroke| stroke.iter().map(|[x, y]| point(px(picture[0] + *x as f32 * picture[2]), px(picture[1] + *y as f32 * picture[3]))).collect()).collect()
        };
        let mut layers = vec![];
        // What they drew stays in sight, and in one's own edit what is there.
        let mut covered = now.notes.iter().find(|note| !theirs && Some(&note.id) == self.open.as_ref()).and_then(|note| bounds_of(&on(note)));
        if let Some(flip) = &now.flip {
            let rate = now.video.film.frame_rate;
            let line = (LINE * picture[2].min(picture[3]) / 480.).clamp(2., 6.);
            for note in now.notes.iter().filter(|note| !note.ink.is_empty()) {
                let open = Some(&note.id) == self.open.as_ref();
                let near = note.frame.is_some_and(|at| (rate.seconds(at) - rate.seconds(flip.frame)).abs() <= NEAR);
                if !near || !Self::pictured(&now, note, cx) {
                    if open {
                        self.draws = None;
                    }
                    continue;
                }
                let strokes = on(note);
                let about = bounds_of(&strokes);
                layers.extend(about.map(|[l, t, r, b]| div().absolute().left(px(l)).top(px(t)).w(px(r - l)).h(px(b - t)).child(veil()).into_any_element()));
                if !open {
                    layers.push(paint(strokes, 1., line, if flip.plays { 1. } else { 0.35 }));
                    continue;
                }
                covered = about;
                let since = match &self.draws {
                    Some((id, since)) if *id == note.id => *since,
                    _ => self.draws.insert((note.id.clone(), Instant::now())).1,
                };
                let way = (since.elapsed().saturating_sub(LOOKS).as_secs_f32() / DRAWS.as_secs_f32()).min(1.);
                let still = t.accessibility.reduce_motion || way >= 1.;
                if !still {
                    window.request_animation_frame();
                }
                // A hand sets off at once, and slows down as it gets there.
                layers.push(paint(strokes, if still { 1. } else { 1. - (1. - way).powi(2) }, line, 1.));
            }
        }
        let view = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
        let gap = t.space.md;
        let wide = (view[0] - 2. * gap).min(NoteCard::WIDE);
        let high = most(picture, view, wide, covered, gap);
        // Too small for one: the comments are on the timeline.
        let card = if wide >= NoteCard::LEAST && view[1] >= 180. { self.the_card(&now, (wide, high), window, cx) } else { self.card = None; None };
        let dt = self.clock.tick(Instant::now()).min(1. / 30.);
        let resized = std::mem::replace(&mut self.room, view) != view;
        root.children(layers).children(card.map(|card| {
            let (high, there) = { let card = card.read(cx); (card.high(), card.there()) };
            let to = match self.placed {
                // Moved by hand it never leaves the viewer.
                Some(at) => {
                    let most = [view[0] - wide - gap, view[1] - high - gap];
                    let at = [0, 1].map(|n| at[n].min(most[n]).max(gap));
                    self.placed = Some(at);
                    at
                }
                None => {
                    let (corner, to) = stands(picture, view, [wide, high], covered, if resized { 0 } else { self.corner }, gap);
                    // With the edge it stands at, not after it.
                    if resized && corner == self.corner && !self.place.moving() {
                        self.place.snap(to);
                    }
                    self.corner = corner;
                    to
                }
            };
            if there == 0. || self.held || t.accessibility.reduce_motion {
                self.place.snap(to);
            } else if self.place.target != to {
                self.place.animate_to(to, Spring::perceptual(0.42, 0.16));
            }
            if self.place.step(dt) {
                window.request_animation_frame();
            } else {
                self.clock.rest();
            }
            let [x, y] = self.place.value;
            let margin = NoteCard::MARGIN;
            div().absolute().left(px(x - margin)).top(px(y - margin))
                .child(div().id("client-card").absolute().left(px(margin)).top(px(margin)).w(px(wide)).h(px(high)).occlude().child(veil()))
                .child(card)
        }))
    }
}

/// The place in the viewer's header the switch is drawn at.
pub const SWITCH: &str = "viewer.review";
/// In a narrower viewer than this its words are the short ones.
const NARROW: f32 = 500.;

/// Mine | Review Link in the viewer's header, where there is a link.
pub struct Switch {
    notes: Entity<ClientNotes>,
    /// The header has a place for it.
    linked: bool,
    control: Option<Entity<NoteSwitch>>,
    /// The videos the rows of its menu are.
    of: Vec<Option<(Uuid, Uuid)>>,
    /// As wide as the header last knew it.
    laid: f32,
}
impl Switch {
    pub fn new(notes: Entity<ClientNotes>, cx: &mut Context<Self>) -> Self {
        cx.observe(&notes, |s, _, cx| s.hear(cx)).detach();
        cx.observe_global::<links::Links>(|s, cx| s.hear(cx)).detach();
        Self { notes, linked: false, control: None, of: vec![], laid: 0. }
    }
    fn hear(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let (this, editor) = (cx.entity().downgrade(), self.notes.read(cx).editor.clone());
        cx.defer(move |cx| {
            let _ = this.update(cx, |s, cx| {
                let linked = s.notes.read(cx).now(cx).is_some();
                if std::mem::replace(&mut s.linked, linked) != linked {
                    cx.defer(move |cx| drop(editor.update(cx, |v, cx| v.update_view_builtins(cx))));
                }
            });
        });
    }
    /// The least it takes in the header: what stands left of it, to have the
    /// switch itself in the middle, gives way.
    pub fn least(&self) -> f32 {
        self.laid
    }
    fn turned(&mut self, to: Turned, cx: &mut Context<Self>) {
        let of = match to {
            Turned::To(n) => match self.of.get(n) {
                Some(Some(of)) => Some(of.clone()),
                _ => return,
            },
            Turned::Theirs(_) => None,
        };
        self.notes.update(cx, |notes, cx| match to {
            Turned::Theirs(false) => notes.back(None, cx),
            _ => notes.look(of.as_ref().map(|(review, video)| (review, video)), cx),
        });
    }
}
impl Render for Switch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notes = self.notes.read(cx);
        let (t, editor) = (notes.tokens.clone(), notes.editor.clone());
        let Some(now) = notes.now(cx) else {
            self.control = None;
            return div();
        };
        // Whose it is, where there is more than one client.
        let several = now.links.len() > 1;
        let room = f32::from(notes.bounds.get().size.width);
        let short = room < NARROW;
        let name = if several && !short { format!("{} V{}", now.review.client, now.video.number) } else { format!("V{}", now.video.number) };
        let (mut rows, mut of) = (vec![], vec![]);
        for link in &now.links {
            if several {
                rows.push(Row::Client(link.client.clone()));
                of.push(None);
            }
            let notes = fix::notes(&link.id, cx);
            for video in links::seen(link) {
                let open = notes.iter().filter(|note| note.video_id == video.id && note.state == NoteState::Open).count() as u32;
                rows.push(Row::Video { title: format!("V{} · {}", video.number, collab::day(video.at)), open, looked_at: video.id == now.video.id });
                of.push(Some((link.id.clone(), video.id.clone())));
            }
        }
        self.of = of;
        if self.control.is_none() {
            let control = cx.new(|cx| NoteSwitch::new(window, cx));
            cx.subscribe(&control, |s: &mut Self, _, to: &Turned, cx| s.turned(*to, cx)).detach();
            self.control = Some(control);
        }
        let Some(control) = self.control.clone() else { return div() };
        control.update(cx, |control, cx| {
            control.show(now.flip.is_some(), &name, rows, short, room * 0.3, &t);
            cx.notify();
        });
        let (beside, wide) = { let control = control.read(cx); (control.name_wide(), control.wide()) };
        // The header lays out what is beside it anew, along with the name.
        if std::mem::replace(&mut self.laid, wide) != wide {
            cx.defer(move |cx| {
                let viewer = editor.upgrade().and_then(|editor| editor.read(cx).builtins.views.get("viewer").cloned());
                viewer.inspect(|viewer| viewer.update(cx, |_, cx| cx.notify()));
            });
        }
        div().w_full().flex().items_center().justify_end().child(div().w(px(beside)).min_w(px(0.)).flex_shrink(1.)).child(div().flex_none().child(control))
    }
}

#[cfg(test)]
mod tests {
    use super::{MOST, Review, moment, most, newest, stands};
    use crate::collab::{fake::Fake, fake_reviews::Scene};

    const WIDE: [f32; 4] = [100., 60., 800., 450.];
    const VIEW: [f32; 2] = [1000., 570.];
    const CARD: [f32; 2] = [360., 130.];

    #[test]
    fn the_card_stands_clear_of_what_they_drew() {
        let covers = |[x, y]: [f32; 2], [l, t, r, b]: [f32; 4], [w, h]: [f32; 2]| x < r && x + w > l && y < b && y + h > t;
        let at = |ink, corner| stands(WIDE, VIEW, CARD, ink, corner, 12.);
        assert_eq!(at(None, 0), (0, [528., 72.]));
        for ink in [[600., 80., 880., 200.], [120., 80., 300., 200.], [600., 380., 880., 490.], [100., 70., 900., 300.]] {
            for corner in 0..4 {
                let (n, to) = at(Some(ink), corner);
                assert!(!covers(to, ink, CARD), "{ink:?} from {corner}");
                // Once there it stays.
                assert_eq!(at(Some(ink), n), (n, to));
            }
        }
        // As high as it likes beside a drawing, else as high as fits over it.
        assert_eq!(most(WIDE, VIEW, CARD[0], Some([600., 300., 700., 400.]), 12.), MOST);
        let middle = [300., 340., 700., 400.];
        let high = most(WIDE, VIEW, CARD[0], Some(middle), 12.);
        assert_eq!(high, 268.);
        assert!(!covers(stands(WIDE, VIEW, [CARD[0], high], Some(middle), 0, 12.).1, middle, [CARD[0], high]));
    }
    #[test]
    fn beside_a_tall_picture_it_leaves_the_picture_alone_and_never_the_viewer() {
        let tall = [380., 10., 310., 550.];
        let (_, [x, _]) = stands(tall, [1070., 570.], CARD, None, 0, 12.);
        assert!(x >= tall[0] + tall[2]);
        // Zoomed far out there is more room under it than beside it.
        let small = [250., 200., 140., 80.];
        let (_, [_, y]) = stands(small, [650., 480.], CARD, None, 0, 12.);
        assert!(y >= small[1] + small[3]);
        for view in [[300., 200.], [420., 900.], [1600., 260.]] {
            let size = [view[0] - 24., 150.];
            let (_, [x, y]) = stands([0., 0., view[0], view[1]], view, size, None, 0, 12.);
            assert!(x >= 12. && y >= 12. && x + size[0] <= view[0] - 12. && y + size[1] <= view[1] - 12., "{view:?}");
        }
    }
    #[test]
    fn a_link_opens_at_the_video_sent_last() {
        let fake = Fake::studio();
        fake.reviews("two", &Scene::default());
        let all = fake.answer("GET", "/v2/reviews?documentId=P1", &serde_json::Value::Null).unwrap();
        let links: Vec<Review> = serde_json::from_value(all["items"].clone()).unwrap();
        let last = links.iter().flat_map(|link| &link.videos).max_by_key(|video| video.at.0).unwrap();
        assert_eq!(newest(&links), Some(last.id.clone()));
        assert_eq!(newest(&[]), None);
    }
    #[test]
    fn a_moment_is_said_as_a_clock_says_it() {
        assert_eq!([0., 9.99, 61., 3661.].map(moment), ["0:00", "0:09", "1:01", "1:01:01"]);
    }
}
