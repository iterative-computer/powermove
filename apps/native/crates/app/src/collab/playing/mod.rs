//! Plays what a comparison shows, in its pictures' place. Either side is a
//! viewer of its own, and both are at one moment, so that turning from one to
//! the other is seen at once. It begins with the first press on the bar over
//! the picture ([`pm_shell::versions::Film`]) and ends with the page.
//!
//! What a side is drawn on, and who says when its next frame is due, is the
//! system's: a layer and its screen's link on the Mac, the window's own frames
//! elsewhere.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac::{Link, Placed, Sheet, seen};
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
use drawn::{Link, Placed, Sheet, seen};

use super::compared::{Place, Plays, Stands, Waits, same_two, stands};
use crate::{
    session::{Controller, frame_start_at, published_rate},
    versions::{NoFrame, Reel, State},
};
use gpui::{AppContext as _, Context, Task, WeakEntity};
use pm_engine_service::{MediaCatalog, Viewer, resources::ResourceFeed};
use pm_kernel::Snapshot;
use pm_protocol::{
    clock::{SeekMode, TransportCommand},
    common::{PlaybackRate, TICKS_PER_SECOND, Ticks},
};
use pm_text::host::{FontBroker, FontsFor};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct Playing {
    place: Place,
    /// Between which two, where, and how far on.
    states: [Option<State>; 2],
    stands: Stands,
    /// Which of the two is looked at.
    after: bool,
    plays: bool,
    /// The pointer has the playhead: it goes on from where that is let go.
    held: bool,
    /// Something of it is seen, and of which side.
    live: bool,
    shown: Option<usize>,
    sides: [Side; 2],
    link: Option<Link>,
    tick: Tick,
    wake: async_channel::Sender<()>,
    /// Ends what is still read for it.
    stop: Arc<AtomicBool>,
    _goes: Task<()>,
}
/// When the next frame is seen, and how far they are apart.
type Tick = Rc<Cell<Option<(f64, f64)>>>;
/// What a viewer is to play.
struct Plan {
    snapshot: Snapshot,
    composition: String,
    media: MediaCatalog,
    rate: pm_time::Rate,
    /// How long it is, in seconds.
    length: f64,
}
struct Side {
    sheet: Sheet,
    reading: bool,
    /// Read, and not looked at yet.
    reel: Option<Reel>,
    on: Option<On>,
}
/// A side that has its viewer.
struct On {
    viewer: Viewer,
    _placed: Placed,
    /// What stands for its document in the engine; `None` for the open one.
    fonts: Option<(FontBroker, u64)>,
    rate: pm_time::Rate,
    length: f64,
    /// The moment it was sent to, and whether a frame of that came.
    sent: Option<f64>,
    there: bool,
}
impl Drop for On {
    fn drop(&mut self) {
        // Its sound ends now, and not with its last frame.
        let _ = self.viewer.command(TransportCommand::Pause);
        self.viewer.retire();
        if let Some((fonts, document)) = self.fonts.take() {
            fonts.set_project_fonts(document, None);
        }
    }
}
impl Drop for Playing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl On {
    fn frame(&self) -> f64 {
        1. / self.rate.to_f64()
    }
    /// Has it be at `at`, or play from there.
    fn go(&mut self, at: f64, plays: bool) -> anyhow::Result<()> {
        let at = at.clamp(0., (self.length - self.frame()).max(0.));
        let time = frame_start_at(self.rate, at).and_then(|at| Ticks::new(at).ok()).unwrap_or(Ticks::ZERO);
        let rests = self.there && self.sent == Some(at) && !self.viewer.desired_playing();
        (self.sent, self.there) = (Some(at), rests);
        if !plays {
            return self.viewer.scrub(time);
        }
        if !rests {
            self.viewer.command(TransportCommand::Seek { time, mode: SeekMode::Exact })?;
        }
        self.viewer.command(TransportCommand::Play { rate: PlaybackRate::NORMAL })
    }
    /// Has it stop, not seen.
    fn rest(&mut self) {
        let _ = self.viewer.command(TransportCommand::Pause);
        let _ = self.viewer.set_shown(false);
        (self.sent, self.there) = (None, false);
    }
}
impl Playing {
    pub(super) fn is_of(&self, place: Place) -> bool {
        self.place == place
    }
    /// Its page is at `to` now, in a list that was read again.
    pub(super) fn moves(&mut self, from: Place, to: Place) {
        if self.place == from {
            self.place = to;
        }
    }
    pub(super) fn plays(&self) -> Plays {
        Plays { stands: self.stands.clone(), plays: self.plays, live: self.live }
    }
    /// Has the side that is looked at do what is asked for, and the other rest.
    fn go(&mut self) {
        let (at, plays) = (self.stands.at, self.plays && !self.held);
        let side = usize::from(self.after);
        // The one that is seen stays so, and still, until there is the other.
        if let Some(other) = &mut self.sides[1 - side].on {
            let _ = other.viewer.command(TransportCommand::Pause);
        }
        if let Some(on) = &mut self.sides[side].on {
            let _ = on.viewer.set_shown(true);
            if let Err(why) = on.go(at, plays) {
                eprintln!("[playing] {why}");
            }
        }
        if let Some(link) = &self.link {
            link.runs(plays);
        }
        let _ = self.wake.try_send(());
    }
}

/// What came of a look at the side that plays.
enum Seen {
    /// The viewer was busy.
    Again,
    Nothing,
    /// There is something of it to be shown.
    First,
}

impl Controller {
    /// What was pressed on the bar over the picture; whether that is all there
    /// is to do about it.
    pub(crate) fn film_pressed(&mut self, panel: &str, args: &[serde_json::Value], cx: &mut Context<Self>) -> bool {
        let Some(action) = args.first().and_then(|action| action.as_str()) else { return false };
        let with = args.get(1).cloned().unwrap_or_default();
        let place = match panel {
            "sync.branches" => self.sync.branches.as_ref().filter(|open| open.is_open()).map(|open| open.place()),
            "sync.history" => self.sync.history.as_ref().filter(|open| open.is_open()).map(|open| open.place()),
            _ => Some(Place::Sync),
        };
        let Some(place) = place else { return false };
        let moment = || Some((with["at"].as_f64()?, with["after"].as_bool()?));
        match action {
            "play" | "scrub" => {
                if let Some((at, after)) = moment() {
                    self.play_film(place, at, after, action == "scrub", cx);
                }
            }
            "pause" | "let-go" => {
                if let Some(playing) = &mut self.sync.playing {
                    playing.held = false;
                    playing.plays &= action == "let-go";
                    playing.go();
                    // What was on its way said that it plays still.
                    self.host.borrow().film_moves(playing.stands.at, playing.plays);
                }
            }
            "turn" => {
                if let Some(playing) = &mut self.sync.playing {
                    playing.after = with.as_bool().unwrap_or(true);
                    playing.go();
                    self.place_side(cx);
                }
            }
            "mark" => self.look_at_mark(place, with.as_u64().unwrap_or(0) as usize, cx),
            "look" if self.plays_live() => {
                self.sync.next = None;
                if let Some((two, ..)) = self.compared(place) {
                    two.pick(with.as_u64().unwrap_or(0) as usize);
                }
                self.film_follows(place, cx);
            }
            "away" if self.plays_live() => {
                if let Some((two, ..)) = self.compared(place) {
                    two.unpick();
                }
                self.film_follows(place, cx);
            }
            "closed" | "list" | "pick" => {
                self.sync.playing = None;
                return false;
            }
            _ => return false,
        }
        true
    }
    fn plays_live(&self) -> bool {
        self.sync.playing.as_ref().is_some_and(|playing| playing.live)
    }
    /// Shows the change of the `n`th mark, where that is.
    fn look_at_mark(&mut self, place: Place, n: usize, cx: &mut Context<Self>) {
        self.sync.next = None;
        let Some((two, ..)) = self.compared(place) else { return };
        two.pick_mark(n);
        if self.sync.playing.is_some() {
            self.film_follows(place, cx);
        } else {
            self.show_with_pictures(place, Waits::Picked, cx);
        }
    }
    /// Plays the film of the page of `place` from `at`, or has it stand there.
    fn play_film(&mut self, place: Place, at: f64, after: bool, held: bool, cx: &mut Context<Self>) {
        if self.sync.playing.as_ref().is_none_or(|playing| !playing.is_of(place)) {
            let Some((states, stands)) = self.compared(place).and_then(|(two, ..)| two.to_play()) else { return };
            self.begin_film(place, states, Stands { at, ..stands }, after, false, cx);
        }
        let Some(playing) = &mut self.sync.playing else { return };
        (playing.after, playing.held) = (after, held);
        playing.plays |= !held;
        let end = playing.sides[usize::from(after)].on.as_ref().map_or(playing.stands.length, |on| on.length);
        let over = !held && at >= end - 0.05;
        playing.stands.at = if over { 0. } else { at };
        playing.go();
    }
    /// The film goes to what is picked now, which may be in another one.
    fn film_follows(&mut self, place: Place, cx: &mut Context<Self>) {
        let Some((two, versions, _)) = self.compared(place) else { return };
        let (states, picked) = (two.between(), two.picked());
        let Some(playing) = &mut self.sync.playing else { return };
        let same = same_two(&playing.states, &states);
        let (composition, at) = picked.unwrap_or_else(|| (playing.stands.composition.clone(), playing.stands.at));
        if same && playing.stands.composition == composition {
            playing.stands.at = at.clamp(0., playing.stands.length);
            playing.go();
        } else if let Some(stands) = versions.and_then(|versions| stands(&versions, &states, (composition, at))) {
            let (after, plays) = (playing.after, playing.plays);
            self.begin_film(place, states, stands, after, plays, cx);
        }
        self.show_compared(place);
    }
    /// Has the open page be ready to play that, with what plays there now seen
    /// until there is something of it.
    fn begin_film(&mut self, place: Place, states: [Option<State>; 2], stands: Stands, after: bool, plays: bool, cx: &mut Context<Self>) {
        if self.running() {
            self.transport(TransportCommand::Pause);
        }
        let live = self.sync.playing.take().is_some_and(|old| old.live);
        let sides = self.film_sheets().map(|sheet| Side { sheet, reading: false, reel: None, on: None });
        let (wake, woken) = async_channel::bounded(1);
        let (news, tell) = (self.engine.notifications(), wake.clone());
        cx.spawn(async move |_, _| while news.recv().await.is_ok() && tell.send(()).await.is_ok() {}).detach();
        let goes = cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while woken.recv().await.is_ok() {
                while matches!(this.update(cx, |v, cx| v.film_goes(cx)), Ok(true)) {
                    cx.background_executor().timer(std::time::Duration::from_millis(1)).await;
                }
            }
        });
        let ratio = stands.ratio;
        self.sync.playing = Some(Playing {
            place,
            states,
            stands,
            after,
            plays,
            held: false,
            live,
            shown: None,
            sides,
            link: None,
            tick: Rc::default(),
            wake,
            stop: Arc::default(),
            _goes: goes,
        });
        // As large as the page has it, which may be another shape's.
        self.show_compared(place);
        let Some(playing) = &self.sync.playing else { return };
        let sheets = playing.sides.each_ref().map(|side| &side.sheet);
        let Some(link) = self.film_link(sheets, ratio, playing.tick.clone(), playing.wake.clone()) else {
            self.sync.playing = None;
            return;
        };
        if let Some(playing) = &mut self.sync.playing {
            playing.link = Some(link);
        }
        self.place_side(cx);
    }
    /// Gives the side that is looked at its viewer, once it is read.
    fn place_side(&mut self, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.sync.playing else { return };
        let n = usize::from(playing.after);
        if playing.sides[n].on.is_some() {
            return;
        }
        let open = self.published.clone().filter(|open| matches!(playing.states[n], Some(State::Open)) && open.snapshot.render_comp() == playing.stands.composition);
        let (plan, fonts, feed) = if let Some(open) = open {
            let plan = Plan {
                snapshot: open.snapshot.clone(),
                composition: playing.stands.composition.clone(),
                media: self.media.clone(),
                rate: published_rate(&open),
                length: crate::session::composition_duration(&open),
            };
            (plan, None, self.resource_feed.clone())
        } else if let Some(reel) = playing.sides[n].reel.take() {
            let document = reel.snapshot.doc_id;
            let fonts = self.font_broker.clone().inspect(|broker| {
                let own = match reel.fonts {
                    FontsFor::Job(fonts) => fonts,
                    FontsFor::Project(open) => broker.for_project(open).project_fonts(),
                };
                broker.set_project_fonts(document, own);
            });
            let feed = reel.resources.map_or_else(|| self.resource_feed.clone(), ResourceFeed::new);
            let plan = Plan { snapshot: reel.snapshot, composition: reel.composition, media: reel.media, rate: reel.rate, length: reel.length };
            (plan, fonts.map(|fonts| (fonts, document)), feed)
        } else {
            return self.read_side(n, cx);
        };
        let sheet = playing.sides[n].sheet.clone();
        let (rate, length) = (plan.rate, plan.length);
        let Some(config) = self.film_config(plan, &sheet) else { return };
        let viewer = match self.engine.viewer_fed(config, &feed) {
            Ok(viewer) => viewer,
            Err(why) => {
                if let Some((fonts, document)) = fonts {
                    fonts.set_project_fonts(document, None);
                }
                self.end_film(cx);
                return self.say(format!("It can’t be played: {why}"), cx);
            }
        };
        let _ = self.master(&viewer);
        let _ = viewer.media_mode(self.media_mode);
        let _ = viewer.adapt_drags(true);
        let Some(placed) = self.film_placed(&viewer, sheet) else { return viewer.retire() };
        let Some(playing) = &mut self.sync.playing else { return };
        playing.sides[n].on = Some(On { viewer, _placed: placed, fonts, rate, length, sent: None, there: false });
        playing.go();
    }
    /// Reads the `n`th side, to be placed once it is looked at.
    fn read_side(&mut self, n: usize, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.sync.playing else { return };
        let Some(state) = playing.states[n].clone().filter(|_| !std::mem::replace(&mut playing.sides[n].reading, true)) else { return };
        let (composition, stop) = (playing.stands.composition.clone(), playing.stop.clone());
        let Some(versions) = self.versions() else { return };
        let ends = stop.clone();
        let work = cx.background_spawn(async move { versions.reel(&state, &composition, &|| ends.load(Ordering::Relaxed)) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                let Some(playing) = v.sync.playing.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                let looked_at = usize::from(playing.after) == n;
                playing.sides[n].reading = false;
                match read {
                    Ok(reel) => {
                        playing.sides[n].reel = Some(reel);
                        if looked_at {
                            v.place_side(cx);
                        }
                    }
                    Err(NoFrame::Stopped) => {}
                    // Its picture says why there is none.
                    Err(_) if looked_at => v.end_film(cx),
                    Err(_) => {}
                }
            });
        })
        .detach();
    }
    /// The pictures are there again.
    fn end_film(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.sync.playing.take().map(|playing| playing.place) else { return };
        self.show_with_pictures(place, Waits::Picked, cx);
    }
    /// A frame came, or is due: shows the side that is ready, and where it is.
    /// Whether it has to be asked again.
    fn film_goes(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(playing) = &self.sync.playing else { return false };
        if let Some(link) = &playing.link {
            link.looks();
        }
        if !self.host.borrow().versions_open() {
            self.sync.playing = None;
            return false;
        }
        let (place, states) = (playing.place, playing.states.clone());
        // What it is of went, or is something else by now.
        let still = self.compared(place).is_some_and(|(two, ..)| same_two(&two.between(), &states));
        if !still {
            self.end_film(cx);
            return false;
        }
        match self.look_at_film() {
            Seen::Again => return true,
            Seen::Nothing => {}
            Seen::First => {
                self.show_compared(place);
                // For the other to be there once one turns to it.
                let other = self.sync.playing.as_ref().map(|playing| usize::from(!playing.after));
                if let Some(other) = other.filter(|other| self.sync.playing.as_ref().is_some_and(|playing| playing.sides[*other].on.is_none() && playing.sides[*other].reel.is_none())) {
                    self.read_side(other, cx);
                }
            }
        }
        false
    }
    fn look_at_film(&mut self) -> Seen {
        let Some(playing) = &mut self.sync.playing else { return Seen::Nothing };
        let (side, runs) = (usize::from(playing.after), playing.plays && !playing.held);
        let Side { sheet, on: Some(on), .. } = &mut playing.sides[side] else { return Seen::Nothing };
        let Some(sample) = on.viewer.try_playback_tick(playing.tick.take()) else { return Seen::Again };
        let frame = sample.status.frame.as_ref().filter(|frame| frame.gpu_ok);
        let at = frame.and_then(|frame| Some((seen(sheet, frame)?.get() as f64 / TICKS_PER_SECOND as f64, frame.stand_ins)));
        if let (Some((at, stand_ins)), Some(sent)) = (at, on.sent) {
            let past = at - sent;
            on.there |= past > -1.5 * on.frame() && if runs { past < 1. } else { past < 1.5 * on.frame() && !stand_ins };
        }
        if !on.there {
            return Seen::Nothing;
        }
        if runs {
            if sample.playing {
                playing.stands.at = at.map_or(playing.stands.at, |(at, _)| at);
            } else {
                // It is through.
                (playing.plays, playing.stands.at) = (false, on.length);
                if let Some(link) = &playing.link {
                    link.runs(false);
                }
            }
            self.host.borrow().film_moves(playing.stands.at, playing.plays);
        }
        if playing.shown == Some(side) {
            return Seen::Nothing;
        }
        self.host.borrow().film_shows(side);
        if let Some(other) = &mut playing.sides[1 - side].on {
            other.rest();
        }
        playing.shown = Some(side);
        if std::mem::replace(&mut playing.live, true) && playing.sides[1 - side].on.is_some() {
            return Seen::Nothing;
        }
        Seen::First
    }
    /// The open project is another one now: what plays of it follows.
    pub(crate) fn film_published(&mut self, open: &pm_kernel::Published) {
        let Some(playing) = &self.sync.playing else { return };
        for on in playing.sides.iter().filter_map(|side| side.on.as_ref()).filter(|on| on.fonts.is_none()) {
            let _ = on.viewer.publish(open);
        }
    }
}
