//! The watcher's side of the editor: the viewer plays the very video they
//! watched, and the timeline shows the edit it was made from. It is for
//! looking. The editor's own edit stands as they left it, and nothing here
//! writes to it: no undo step, no save, no other selection or playhead.
//!
//! The editor's own viewer, timeline and publication stay where they always
//! are (`Controller::viewer`, `builtins.timeline`, `published`), only not
//! looked at, so that whatever else goes on in the project, an agent's run or
//! a pull, goes on in them and never here. What the person sees and reaches
//! asks this module first: the picture and the playhead ([`viewer`],
//! [`timeline`]), every command ([`commands`]) and, behind those, the kernel,
//! which takes no edit of theirs meanwhile ([`pm_kernel::Looks`]).
pub(crate) mod commands;
#[cfg(debug_assertions)]
pub(crate) mod dev;
mod edit;
mod film;
pub(crate) mod look;
mod stills;

use crate::playback::Placeholder;
use crate::{gizmo::ViewPlacement, review::{files, links}, session::Controller};
use film::{Frames, Screen, seconds};
use gpui::{Context, Entity};
use pm_cloud_client::{Error, wire::{Uuid, reviews::{Review, ReviewVideo, VideoState}}};
use pm_engine_service::{PlaybackTick, Viewer};
use pm_kernel::Looks;
use pm_protocol::{clock::{ClockSample, SeekMode, TransportCommand, TransportState}, common::PlaybackRate};
use std::{cell::Cell, rc::Rc, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    Loading,
    There,
    /// Its bytes were removed: only the notes' pictures are left.
    Gone,
    /// Not on this Mac, and the cloud is out of reach.
    Away,
}
impl Picture {
    /// Why there is no video, for the person.
    fn why(self) -> &'static str {
        match self {
            Picture::Loading | Picture::There => "",
            Picture::Gone => "This video was removed",
            Picture::Away => "This video can’t be shown right now",
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Flip {
    pub review: Uuid,
    pub video: Uuid,
    pub picture: Picture,
    /// This Mac has the edit the video was made from. Without it the timeline
    /// is the video's length and nothing in it.
    pub edit: bool,
    /// The frame of the video that shows.
    pub frame: u32,
    pub plays: bool,
}

/// How long the picture there is may stay while the first frame of the other
/// is drawn; past that a small one of it stands in.
const PATIENCE: Duration = Duration::from_millis(70);
/// The same going back, for a picture of what an agent changed meanwhile.
const BACK: Duration = Duration::from_millis(150);

/// What a window has of it: the side that is looked at, and what is kept of
/// the watcher's for the next turn.
#[derive(Default)]
pub(crate) struct Side {
    on: Option<On>,
    screen: Option<Screen>,
    edit: Option<edit::Edit>,
    /// Turned back, with the film seen until the editor's own picture is new,
    /// and is of the moment that is gone to.
    back: Option<Option<f64>>,
    /// The video whose edit is being read.
    reads: Option<Uuid>,
    stills: stills::Made,
    /// Agents' commands that run right now: they are for the editor's own edit.
    agents: Rc<Cell<usize>>,
    /// The command that runs is one of theirs.
    pub(crate) commanded: bool,
    /// The turn an answer is for.
    turn: u64,
}
/// The watcher's side while it is looked at.
struct On {
    review: Review,
    video: ReviewVideo,
    frames: Option<Frames>,
    picture: Picture,
    /// Gone to, or seen last while it plays.
    frame: u32,
    plays: bool,
    /// Its picture, or one that stands in, is what the viewer shows.
    seen: bool,
    begun: Instant,
    small: Option<Placeholder>,
    shuttle: crate::shuttle::Shuttle,
    /// Said that this is not theirs to change, for this turn.
    said: bool,
    left: Left,
    stop: Arc<AtomicBool>,
    /// The picture of a note may come while there is no video.
    _links: gpui::Subscription,
}
impl Drop for On {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
/// How the editor's own side of the viewer was left.
struct Left {
    view: ViewPlacement,
    dimensions: [f64; 2],
    background: Option<u32>,
}

pub fn state(v: &Controller) -> Option<Flip> {
    v.flip.on.as_ref().map(|on| Flip {
        review: on.review.id.clone(),
        video: on.video.id.clone(),
        picture: on.picture,
        edit: v.flip.edit.as_ref().is_some_and(|edit| edit.is_of(&on.video) && edit.whole()),
        frame: on.frame,
        plays: on.plays,
    })
}
/// Turns to the watcher's side, at `frame`; without one, at the moment that
/// was looked at. From another video it goes there.
pub fn enter(v: &mut Controller, review: &Review, video: &ReviewVideo, frame: Option<u32>, cx: &mut Context<Controller>) {
    if v.session.is_none() || v.published.is_none() {
        return;
    }
    if v.flip.on.as_ref().is_some_and(|on| on.video.id == video.id) {
        if let Some(frame) = frame {
            go(v, frame, cx);
        }
        return;
    }
    let was = match &v.flip.on {
        Some(on) => moment(&on.video, on.frame),
        None => v.sought(),
    };
    let left = match v.flip.on.take() {
        // From one video to another: what was left stays that.
        Some(mut on) => {
            pause_film(v, &mut on);
            put_away(v);
            std::mem::replace(&mut on.left, Left { view: ViewPlacement::default(), dimensions: [1., 1.], background: None })
        }
        None => {
            if v.flip.back.take().is_some() {
                uncover(v);
            }
            let typing = v.builtins.gizmos.as_ref().is_some_and(|gizmos| gizmos.read(cx).text_open().is_some());
            let left = leave_own(v, cx);
            v.close_studio_panes();
            hold(v, typing, cx);
            left
        }
    };
    let frames = Frames::of(video);
    let last = frames.map_or(0, |frames| frames.count - 1);
    v.flip.turn += 1;
    v.flip.on = Some(On {
        review: review.clone(),
        video: video.clone(),
        frames,
        picture: Picture::Loading,
        frame: frame.or(frames.map(|frames| frames.at_seconds(was))).unwrap_or(0).min(last),
        plays: false,
        seen: false,
        begun: Instant::now(),
        small: None,
        shuttle: Default::default(),
        said: false,
        left,
        stop: Arc::default(),
        _links: cx.observe_global::<links::Links>(|v, cx| {
            if v.flip.screen.is_none() && v.flip.on.as_ref().is_some_and(|on| on.seen) {
                stand(v, cx);
            }
        }),
    });
    // As large as theirs where it has the same shape, so that nothing moves.
    let (own, film) = (v.dimensions, [f64::from(video.film.width), f64::from(video.film.height)]);
    if (own[0] / own[1] - film[0] / film[1]).abs() > 0.004 {
        v.dimensions = film;
        v.view.place(None, [0., 0.]);
        v.view.written();
    }
    v.background = Some(0);
    let layer = v.flip.screen.as_mut().filter(|screen| screen.video == video.id).and_then(|screen| screen.layer.take());
    if layer.is_none() {
        v.flip.screen = None;
    }
    let layer = layer.unwrap_or_else(|| film::layer(v));
    {
        let mut host = v.host.borrow_mut();
        #[cfg(target_os = "macos")]
        host.viewer_over(layer);
        #[cfg(not(target_os = "macos"))]
        let _ = layer;
        let scale = v.view.shown_scale(v.dimensions, host.viewer_zoom_limit(v.dimensions));
        host.viewer_transform(v.dimensions, Some(scale), v.view.shown_pan());
        host.place_viewer();
    }
    play_file(v, cx);
    edit::ready(v, video, cx);
    follow(v, cx);
    look::put(v, cx);
    v.follow_shown(cx);
    v.update_view_builtins(cx);
    wait_for(v, PATIENCE, cx);
    changed(v, cx);
}
pub fn go(v: &mut Controller, frame: u32, cx: &mut Context<Controller>) {
    let Some(on) = &mut v.flip.on else { return };
    on.frame = frame.min(on.frames.map_or(0, |frames| frames.count - 1));
    on.plays = false;
    seek(v);
    if v.flip.screen.is_none() {
        stand(v, cx);
    }
    follow(v, cx);
    changed(v, cx);
}
/// Has the timeline show the moment gone to, as it does while it plays.
fn follow(v: &Controller, cx: &mut Context<Controller>) {
    let Some(timeline) = v.flip.edit.as_ref().map(|edit| edit.timeline.clone()) else { return };
    let time = time(v);
    // It may be what asked to go there.
    cx.defer(move |cx| timeline.update(cx, |timeline, cx| timeline.follow_playhead(time, cx)));
}
/// Back to the editor's own edit, just as it was left.
pub fn leave(v: &mut Controller, cx: &mut Context<Controller>) {
    leave_to(v, None, cx);
}
/// The same, to the moment `to` of it: nobody sees where it stood before.
pub fn leave_to(v: &mut Controller, to: Option<f64>, cx: &mut Context<Controller>) {
    let Some(mut on) = v.flip.on.take() else { return };
    pause_film(v, &mut on);
    v.flip.turn += 1;
    let stage = (v.view.stage, v.view.margin);
    v.view = std::mem::take(&mut on.left.view);
    (v.view.stage, v.view.margin) = stage;
    (v.dimensions, v.background) = (on.left.dimensions, on.left.background);
    v.view_write = None;
    let scale = v.view.shown_scale(v.dimensions, v.zoom_limit());
    v.view.scale.set(scale);
    v.action_toast = v.action_toast.take().filter(|_| !on.said);
    if let Some(session) = &v.session {
        v.kernel.looks(&session.project, None);
    }
    v.follow_shown(cx);
    look::take_away(v, cx);
    if let Some(to) = to {
        v.seek(to);
    }
    // Unless somebody edited meanwhile, its picture is there as it was.
    let drawn = v.viewer.as_ref().and_then(|viewer| viewer.status().frame);
    if on.seen && v.viewer.is_some() && !drawn.is_some_and(|frame| is_new(v, &frame, to)) {
        v.flip.back = Some(to);
        wait_for(v, BACK, cx);
    } else {
        uncover(v);
    }
    v.poll_linked_sync(cx);
    v.update_builtins(cx);
    changed(v, cx);
}
/// The project is closed, or another one opens here: nothing of it is kept.
pub(crate) fn close(v: &mut Controller, cx: &mut Context<Controller>) {
    leave(v, cx);
    if v.flip.back.take().is_some() {
        uncover(v);
    }
    v.flip = Side { turn: v.flip.turn + 1, ..Side::default() };
}
/// Where a frame of `video` is in the composition, in seconds.
pub fn moment(video: &ReviewVideo, frame: u32) -> f64 {
    video.range.start as f64 / pm_protocol::common::TICKS_PER_SECOND as f64 + video.film.frame_rate.seconds(frame)
}
/// Has a video that is likely looked at next be on this Mac by then, and its
/// edit read.
pub fn fetch_ahead(v: &mut Controller, review: &Review, video: &ReviewVideo, cx: &mut Context<Controller>) {
    if v.flip.on.is_none() {
        edit::ready(v, video, cx);
    }
    let Some(file) = video.video.clone() else { return };
    if files::has(&v.profile, &file.sha256) {
        stills::due(v, review, video, cx);
        if stills::kept(&v.profile, video).any() || !v.flip.stills.asks(&video.id) {
            return;
        }
    }
    let (profile, ids) = (v.profile.clone(), (review.id.clone(), video.id.clone()));
    let (this, stop, of) = (cx.entity().downgrade(), v.flip.stills.stop.clone(), (review.clone(), video.clone()));
    let watch = stop.clone();
    let small = video.clone();
    crate::collab::run(cx, move |cloud| {
        // The small ones first: they stand in while the video still comes.
        stills::small(cloud, &profile, &ids.0, &small);
        files::fetch(cloud, &profile, (&ids.0, &ids.1), &file, &mut |_| !watch.load(Ordering::Relaxed))
    }, move |fetched, cx| {
        let _ = this.update(cx, |v, cx| {
            if fetched.is_ok() && !stop.load(Ordering::Relaxed) {
                stills::due(v, &of.0, &of.1, cx);
            }
        });
    });
}

// ── What the window asks ────────────────────────────────────────────────────

pub(crate) fn is_on(v: &Controller) -> bool {
    v.flip.on.is_some()
}
/// Whether that is a watcher's video, and not only on its way.
pub(crate) fn shows_film(v: &Controller) -> bool {
    v.flip.on.is_some() && v.flip.screen.is_some()
}
/// The viewer whose picture is looked at.
pub(crate) fn viewer(v: &Controller) -> Option<&Viewer> {
    match &v.flip.on {
        Some(_) => v.flip.screen.as_ref().map(|screen| &screen.viewer).or(v.viewer.as_ref()),
        None => v.viewer.as_ref(),
    }
}
/// The timeline that is looked at.
pub(crate) fn timeline(v: &Controller) -> Option<&Entity<crate::timeline_surface::TimelineSurface>> {
    match (&v.flip.on, &v.flip.edit) {
        (Some(_), Some(edit)) => Some(&edit.timeline),
        _ => v.builtins.timeline.as_ref(),
    }
}
pub(crate) use edit::{header as timeline_header, kind_symbol, panel as timeline_panel};
/// How long the timeline that is looked at is, and its rate.
pub(crate) fn measures(v: &Controller) -> (f64, pm_time::Rate) {
    let own = || (v.duration(), v.rate);
    let Some(on) = &v.flip.on else { return own() };
    let Some(frames) = &on.frames else { return own() };
    (v.flip.edit.as_ref().map_or(0., |edit| edit.length).max(seconds(frames.end())), frames.rate)
}
/// The moment that is looked at.
pub(crate) fn time(v: &Controller) -> f64 {
    match v.flip.on.as_ref().and_then(|on| Some((on, on.frames.as_ref()?))) {
        Some((on, frames)) => seconds(frames.begins(on.frame)),
        None => v.time(),
    }
}
/// What the viewer's header and its bar say of it.
pub(crate) fn fact(v: &Controller) -> serde_json::Value {
    let Some(on) = &v.flip.on else { return serde_json::Value::Null };
    let (duration, rate) = measures(v);
    serde_json::json!({
        "w": v.dimensions[0], "h": v.dimensions[1], "zoom": v.view.zoom,
        "time": time(v), "playing": on.plays, "duration": duration, "fps": rate.to_f64(),
    })
}
/// Zoom and pan of the editor's own picture, whichever is looked at.
pub(crate) fn own_view(v: &Controller) -> &ViewPlacement {
    v.flip.on.as_ref().map_or(&v.view, |on| &on.left.view)
}
/// The same for what a publication says of it.
pub(crate) fn own_view_mut(v: &mut Controller) -> &mut ViewPlacement {
    v.flip.on.as_mut().map_or(&mut v.view, |on| &mut on.left.view)
}
/// The editor's own composition has another size or ground: kept for the way
/// back. Whether that is all there is to do.
pub(crate) fn takes_frame(v: &mut Controller, dimensions: [f64; 2], background: Option<u32>) -> bool {
    let Some(on) = &mut v.flip.on else { return false };
    (on.left.dimensions, on.left.background) = (dimensions, background);
    true
}

// ── The film ────────────────────────────────────────────────────────────────

/// Ends what the person was in the middle of, as it would by itself, and
/// keeps how they left it.
fn leave_own(v: &mut Controller, cx: &mut Context<Controller>) -> Left {
    v.cancel_gesture(cx);
    if v.running() {
        v.transport(TransportCommand::Pause);
    }
    v.end_run();
    v.skim(None, Controller::event_time());
    v.action_toast = None;
    // A zoom not yet written is written now: later it would be the film's.
    v.view_write = None;
    v.persist_ui();
    v.host.borrow_mut().defer_viewer_raster(false);
    let view = v.view.clone();
    Left { view: std::mem::replace(&mut v.view, view), dimensions: v.dimensions, background: v.background }
}
/// From here on the kernel takes nothing of theirs. What they just finished
/// (a text they typed) is on its way there still, and goes first.
fn hold(v: &Controller, typing: bool, cx: &mut Context<Controller>) {
    let Some(project) = v.session.as_ref().map(|session| session.project.clone()) else { return };
    let turn = v.flip.turn + 1;
    if !typing {
        return v.kernel.looks(&project, Some(Looks::Still));
    }
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(Duration::from_millis(300)).await;
        let _ = this.update(cx, |v, _| {
            if v.flip.on.is_some() && v.flip.turn >= turn {
                v.kernel.looks(&project, Some(Looks::Still));
            }
        });
    })
    .detach();
}
/// An agent's command is running: it is for the editor's own edit, which the
/// person can't change now. Until this is dropped the kernel takes it.
pub(crate) struct Agent {
    kernel: pm_kernel::KernelHandle,
    project: String,
    running: Rc<Cell<usize>>,
}
impl Drop for Agent {
    fn drop(&mut self) {
        self.running.set(self.running.get() - 1);
        if self.running.get() == 0 {
            self.kernel.looks(&self.project, Some(Looks::Still));
        }
    }
}
pub(crate) fn agent(v: &Controller) -> Option<Agent> {
    let project = v.session.as_ref().filter(|_| is_on(v))?.project.clone();
    v.flip.agents.set(v.flip.agents.get() + 1);
    v.kernel.looks(&project, None);
    Some(Agent { kernel: v.kernel.clone(), project, running: v.flip.agents.clone() })
}

/// Plays the file, once it is on this Mac.
fn play_file(v: &mut Controller, cx: &mut Context<Controller>) {
    let Some(on) = &mut v.flip.on else { return };
    let Some(frames) = on.frames else {
        on.picture = Picture::Away;
        return;
    };
    if on.video.state == VideoState::Removed {
        on.picture = Picture::Gone;
    }
    if v.flip.screen.is_some() {
        return seek(v);
    }
    let Some(file) = on.video.video.clone() else {
        if on.picture == Picture::Loading {
            on.picture = Picture::Away;
        }
        return stand_in(v, cx);
    };
    let video = on.video.clone();
    if let Some(held) = files::hold(&v.profile, &file.sha256) {
        let layer = film::own_layer(v);
        match Screen::open(v, &video, &frames, held, &layer) {
            Ok(screen) => {
                v.flip.screen = Some(screen);
                v.follow_shown(cx);
                seek(v);
            }
            Err(why) => {
                eprintln!("[review] the video can't be played: {why}");
                if let Some(on) = &mut v.flip.on {
                    on.picture = Picture::Away;
                }
                stand_in(v, cx);
            }
        }
        return;
    }
    stand_in(v, cx);
    if v.flip.on.as_ref().is_some_and(|on| on.picture == Picture::Gone) {
        return;
    }
    let Some(on) = &v.flip.on else { return };
    let (stop, turn) = (on.stop.clone(), v.flip.turn);
    let (profile, review) = (v.profile.clone(), on.review.id.clone());
    let this = cx.entity().downgrade();
    crate::collab::run(cx, move |cloud| {
        files::fetch(cloud, &profile, (&review, &video.id), &file, &mut |_| !stop.load(Ordering::Relaxed))
    }, move |fetched, cx| {
        let _ = this.update(cx, |v, cx| {
            if v.flip.turn != turn {
                return;
            }
            let Some(on) = &mut v.flip.on else { return };
            match fetched {
                Ok(()) => play_file(v, cx),
                Err(Error::Stopped) => {}
                Err(Error::Refused(why)) if matches!(why.status, 404 | 410) => on.picture = Picture::Gone,
                Err(why) => {
                    eprintln!("[review] the video didn't come: {why:?}");
                    on.picture = Picture::Away;
                }
            }
            if v.flip.screen.is_none() {
                stand(v, cx);
            }
            changed(v, cx);
        });
    });
}
/// A small picture of the frame, or of the video, until there is the video.
fn stand_in(v: &mut Controller, cx: &mut Context<Controller>) {
    let Some(on) = &v.flip.on else { return };
    let (turn, profile) = (v.flip.turn, v.profile.clone());
    let (review, video) = (on.review.id.clone(), on.video.clone());
    let waited = on.begun.elapsed() >= PATIENCE;
    if waited || stills::kept(&profile, &video).any() {
        stand(v, cx);
    }
    let this = cx.entity().downgrade();
    crate::collab::run(cx, move |cloud| Ok(stills::small(cloud, &profile, &review, &video)), move |_, cx| {
        let _ = this.update(cx, |v, cx| {
            if v.flip.turn == turn {
                stand(v, cx);
                changed(v, cx);
            }
        });
    });
}
/// Puts up the best there is of the frame while there is no video: the
/// picture of a note written on it, one of the small ones, or an empty frame
/// that says why. Never the editor's own picture.
fn stand(v: &mut Controller, cx: &mut Context<Controller>) {
    let Some(on) = v.flip.on.as_ref().filter(|on| on.picture != Picture::There) else { return };
    let note = links::notes(&on.review.id, cx).into_iter().find(|note| note.video_id == on.video.id && note.frame == Some(on.frame));
    let note = note.and_then(|note| links::still(&on.review.id, &note, cx)).map(|file| (file, stills::WHOLE));
    let picture = note.or_else(|| stills::kept(&v.profile, &on.video).of(&on.video, on.frame));
    #[cfg(not(target_os = "macos"))]
    let small = {
        let was = on.small.as_ref();
        Some(Placeholder::over(picture, on.picture.why(), was, v.playback_wake.clone(), cx))
    };
    #[cfg(target_os = "macos")]
    let (layer, tokens) = (v.host.borrow().viewer_layer(), v.host.borrow().tokens.clone());
    #[cfg(target_os = "macos")]
    let small = picture.and_then(|(file, part)| Placeholder::over(&layer, &file, 0, part));
    #[cfg(target_os = "macos")]
    let small = small.or_else(|| Placeholder::empty(&layer, on.picture.why(), &tokens));
    let Some(on) = &mut v.flip.on else { return };
    on.small = small;
    if on.small.is_some() && !std::mem::replace(&mut on.seen, true) {
        v.host.borrow_mut().viewer_covered(true);
    }
}
/// Has the film, or what stands in for it, be at the frame gone to.
fn seek(v: &mut Controller) {
    let Some((on, frames)) = v.flip.on.as_ref().and_then(|on| Some((on, on.frames?))) else { return };
    if let Some(screen) = &v.flip.screen {
        let _ = screen.viewer.scrub(frames.begins(on.frame));
    }
    wake(v);
}
fn pause_film(v: &Controller, on: &mut On) {
    on.plays = false;
    if let Some(screen) = &v.flip.screen {
        let _ = screen.viewer.command(TransportCommand::Pause);
        // Where the person will find it: a pause can land later than it shows.
        if let Some(frames) = &on.frames {
            let _ = screen.viewer.scrub(frames.begins(on.frame));
        }
    }
}
/// The film's layer goes back to it.
fn put_away(v: &mut Controller) {
    #[cfg(not(target_os = "macos"))]
    let layer = None;
    #[cfg(target_os = "macos")]
    let layer = v.host.borrow_mut().viewer_back();
    if let Some(screen) = &mut v.flip.screen {
        screen.layer = layer;
    }
}
/// Whether the watcher's side is what the viewer has to show: its own picture
/// stays until there is one of theirs, and theirs until there is its own.
#[cfg(not(target_os = "macos"))]
pub(crate) fn covers(v: &Controller) -> bool {
    v.flip.on.as_ref().is_some_and(|on| on.seen) || v.flip.back.is_some()
}
/// The film's viewer, kept from one turn to the next.
#[cfg(not(target_os = "macos"))]
pub(crate) fn film(v: &Controller) -> Option<&Viewer> {
    v.flip.screen.as_ref().map(|screen| &screen.viewer)
}
/// What stands in for it.
#[cfg(not(target_os = "macos"))]
pub(crate) fn small(v: &Controller) -> Option<&Placeholder> {
    v.flip.on.as_ref()?.small.as_ref()
}
/// Whether a picture of the film of this moment is one to begin with: that of
/// the frame gone to, and any while it plays.
#[cfg(not(target_os = "macos"))]
pub(crate) fn begins_with(v: &Controller, at: pm_protocol::common::Ticks) -> bool {
    let of = |on: &On| on.plays || on.frames.is_some_and(|frames| frames.at(at) == on.frame);
    v.flip.on.as_ref().is_some_and(of)
}
fn uncover(v: &mut Controller) {
    v.flip.back = None;
    put_away(v);
    wake(v);
}
/// The film's viewer draws while it can be seen, as the editor's own does.
pub(crate) fn follow_shown(v: &mut Controller, shown: bool) {
    let shown = shown && v.flip.on.is_some();
    if let Some(screen) = v.flip.screen.as_mut().filter(|screen| screen.shown != Some(shown))
        && screen.viewer.set_shown(shown).is_ok()
    {
        screen.shown = Some(shown);
    }
}
/// Looks again after `time`, should nothing come before.
fn wait_for(v: &Controller, time: Duration, cx: &mut Context<Controller>) {
    let turn = v.flip.turn;
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(time).await;
        let _ = this.update(cx, |v, cx| {
            if v.flip.turn != turn {
                return;
            }
            if v.flip.back.is_some() {
                uncover(v);
            } else if v.flip.on.as_ref().is_some_and(|on| !on.seen) {
                // The video is here, and its frame only late: once more.
                match v.flip.screen.is_some() && time < BACK && !stills::kept_any(v) {
                    true => wait_for(v, BACK, cx),
                    false => stand_in(v, cx),
                }
            }
        });
    })
    .detach();
}
fn wake(v: &Controller) {
    if let Some(wake) = &v.playback_wake {
        let _ = wake.try_send(());
    }
}
fn changed(v: &mut Controller, cx: &mut Context<Controller>) {
    wake(v);
    v.follow_client(cx);
    // Without a timeline the viewer's own bar has the time.
    if v.timeline_shown == Some(false) {
        v.update_view_builtins(cx);
    }
    cx.notify();
}

/// Plays, or stops.
fn play(v: &mut Controller, rate: PlaybackRate, cx: &mut Context<Controller>) {
    if let Some(why) = v.flip.on.as_ref().filter(|_| v.flip.screen.is_none()).map(|on| on.picture.why()).filter(|why| !why.is_empty()) {
        return commands::say(v, why.into(), cx);
    }
    let (Some(on), Some(screen)) = (&mut v.flip.on, &v.flip.screen) else { return };
    let Some(frames) = on.frames else { return };
    if rate == PlaybackRate::STOPPED {
        let _ = screen.viewer.command(TransportCommand::Pause);
        on.plays = false;
    } else {
        // From its last frame on there is nothing: it begins again.
        if rate.num > 0 && on.frame + 1 >= frames.count {
            on.frame = 0;
        }
        let _ = screen.viewer.command(TransportCommand::Seek { time: frames.begins(on.frame), mode: SeekMode::Exact });
        on.plays = screen.viewer.command_at(TransportCommand::Play { rate }, Controller::event_time()).is_ok();
    }
    changed(v, cx);
}
/// A display tick, or a frame that came. `clock`, the film's, as the playhead
/// and the timecode are to show it.
pub(crate) fn tick(v: &mut Controller, sample: &PlaybackTick, clock: Option<ClockSample>, cx: &mut Context<Controller>) -> Option<ClockSample> {
    let screen = v.flip.screen.as_ref().map(|screen| screen.document);
    if v.home_visible && v.flip.on.as_ref().is_some_and(|on| on.plays) {
        play(v, PlaybackRate::STOPPED, cx);
    }
    let on = v.flip.on.as_mut()?;
    let frames = on.frames?;
    let was = (on.frame, on.plays, on.picture, on.seen);
    let drawn = sample.status.frame.as_ref().filter(|frame| frame.gpu_ok && !frame.stand_ins && screen == Some(frame.stamp.doc_id));
    if on.plays {
        if let Some(clock) = &clock {
            let at = clock.media_time;
            if clock.state != TransportState::Stopped {
                on.frame = frames.at(at);
            }
            // Backwards it ends where the video begins, wherever in its
            // composition that is.
            if clock.rate.num < 0 && at <= frames.begins(0) {
                on.plays = false;
            }
        }
        if !sample.running {
            on.plays = false;
        }
        if !on.plays {
            seek(v);
        }
    }
    let on = v.flip.on.as_mut()?;
    let right = drawn.is_some_and(|frame| on.plays || frames.at(frame.time) == on.frame);
    if right {
        on.picture = Picture::There;
        on.small = None;
        if !std::mem::replace(&mut on.seen, true) {
            crate::diag::line(serde_json::json!({ "flip": "seen", "ms": on.begun.elapsed().as_secs_f64() * 1000. }));
            v.host.borrow_mut().viewer_covered(true);
        }
    }
    // It can't be played: what stands in for it stays.
    if let Some(why) = sample.status.error.as_ref().filter(|_| !right && on.picture == Picture::Loading) {
        eprintln!("[review] the video can't be played: {why}");
        on.picture = Picture::Away;
        stand_in(v, cx);
    }
    let on = v.flip.on.as_ref()?;
    let is = (on.frame, on.plays, on.picture, on.seen);
    if was.1 != is.1 || was.2 != is.2 || was.3 != is.3 {
        cx.notify();
    }
    if was != is {
        v.follow_client(cx);
    }
    let on = v.flip.on.as_ref()?;
    if was != is && !on.plays && on.picture == Picture::There {
        let (review, video) = (on.review.clone(), on.video.clone());
        stills::due(v, &review, &video, cx);
    }
    let on = v.flip.on.as_ref()?;
    // Paused, the playhead stands where it was sent, before its picture came.
    Some(match clock {
        Some(clock) if on.plays => clock,
        Some(clock) => ClockSample { media_time: frames.begins(on.frame), state: TransportState::Stopped, rate: PlaybackRate::STOPPED, ..clock },
        None => return None,
    })
}
/// Whether the editor's own picture is of the edit as it is now, and `to`.
fn is_new(v: &Controller, frame: &pm_engine_service::FrameReport, to: Option<f64>) -> bool {
    let now = v.published.as_ref().map(|p| p.snapshot.revision);
    Some(frame.stamp.revision) == now && to.is_none_or(|to| (seconds(frame.time) - to).abs() < 1. / v.rate.to_f64())
}
/// The editor's own viewer drew something: whether that is what is waited for
/// before it is seen again.
pub(crate) fn own_drew(v: &mut Controller, sample: &PlaybackTick) {
    let Some(to) = v.flip.back else { return };
    if sample.status.frame.as_ref().is_some_and(|frame| frame.gpu_ok && is_new(v, frame, to)) {
        uncover(v);
    }
}
