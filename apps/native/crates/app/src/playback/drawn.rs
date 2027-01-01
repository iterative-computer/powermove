//! The transport's feed where the interface is drawn by GPUI. Two small views
//! are all that is drawn while playing: one under the panels, the picture and
//! its box, and one over them, the playhead, the times and the meters. Before
//! each frame [`run`] picks the engine's newest picture, and both views paint
//! what belongs to it, so all of them are of one frame of the composition.
use super::*;
use crate::{playhead, review::flip};
use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, ContentMask, Context, Corners, DevicePixels, Entity,
    EntityId, IntoElement, PaintQuad, ParentElement as _, Pixels, Render, RenderImage, Styled as _,
    WeakEntity, Window, WindowTextSystem, canvas, div, point, px, rgb, size,
};
use pm_engine_service::{PlaybackTick, Viewer, screen::ScreenPicture, trace};
use pm_protocol::clock::{ClockSample, TransportState};
use pm_shell::{ViewerPlace, layout};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

thread_local! {
    static TEXT: OnceCell<WindowTextSystem> = const { OnceCell::new() };
    static SLOTS: RefCell<HashMap<[u32; 2], f32>> = RefCell::default();
}

/// `00:00:00:00` as the times are written, measured once per size and weight.
pub(crate) fn styled_timecode_slot(t: &pm_design::Tokens, size: f32, weight: f32) -> Slot {
    let wide = TEXT.with(|text| {
        let system = text.get()?;
        let measure = || {
            let line = playhead::figures("00:00:00:00", size, weight, gpui::black(), system);
            f32::from(line.width()).ceil()
        };
        let key = [size.to_bits(), weight.to_bits()];
        Some(SLOTS.with_borrow_mut(|slots| *slots.entry(key).or_insert_with(measure)))
    });
    Slot {
        // No window yet: eight figures and three colons, roughly.
        w: wide.unwrap_or_else(|| (size * 5.9).ceil()) + t.metrics.border,
        h: (size * t.typography.dense_leading).ceil(),
    }
}

/// A `width` pt outline just outside the composition frame, shown only when
/// the comp cannot be told from the surround. Painted with the picture.
#[derive(Default)]
pub struct FrameOutline(Option<(u32, f32)>);
impl FrameOutline {
    pub fn show(&mut self, _: &pm_shell::Host, visible: bool, color: u32, width: f32) {
        self.0 = visible.then_some((color, width));
    }
}

type Wake = async_channel::Sender<()>;

/// A picture out of a file, once it is read: `None` when it can't be.
type Read = Rc<OnceCell<Option<Arc<RenderImage>>>>;
fn read(file: PathBuf, wake: Option<Wake>, cx: &Context<Controller>) -> Read {
    let picture = Read::default();
    let read = cx.background_spawn(async move {
        let mut picture = image::open(file).ok()?.into_rgba8();
        for p in picture.pixels_mut() {
            p.0.swap(0, 2);
        }
        Some(Arc::new(RenderImage::new([image::Frame::new(picture)])))
    });
    let to = picture.clone();
    cx.spawn(async move |_, _| {
        let _ = to.set(read.await);
        if let Some(wake) = wake {
            let _ = wake.try_send(());
        }
    })
    .detach();
    picture
}

/// The picture a project's viewer shows from when its viewer is bound until
/// its first real frame (PM-384), as the viewer fits it.
struct Poster {
    doc_id: u64,
    picture: Read,
}

/// What stands in for a watcher's video until there is the video.
pub(crate) struct Placeholder {
    /// The file, and the part of it that is meant: where it begins, and its
    /// size, 0 to 1 from the top left corner.
    picture: Option<(PathBuf, [f64; 4], Read)>,
    /// Why there is no picture, in an empty frame.
    why: &'static str,
}
impl Placeholder {
    /// `was`, the one until now, may have read the same file.
    pub(crate) fn over(
        picture: Option<(PathBuf, [f64; 4])>,
        why: &'static str,
        was: Option<&Self>,
        wake: Option<Wake>,
        cx: &Context<Controller>,
    ) -> Self {
        let was = was.and_then(|was| was.picture.as_ref());
        let picture = picture.map(|(file, part)| {
            let held = was.filter(|(was, ..)| *was == file);
            let held = held.map(|(.., read)| read.clone());
            let read = held.unwrap_or_else(|| read(file.clone(), wake, cx));
            (file, part, read)
        });
        Self { picture, why }
    }
    /// What it shows, unless its file is still being read.
    fn shows(&self) -> Option<Small> {
        let Some((_, part, read)) = &self.picture else {
            return Some(Small::Empty(self.why));
        };
        Some(match read.get()? {
            Some(picture) => Small::Picture(picture.clone(), *part),
            None => Small::Empty(self.why),
        })
    }
}
#[derive(Clone)]
enum Small {
    Picture(Arc<RenderImage>, [f64; 4]),
    Empty(&'static str),
}

/// A viewer that the window shows, or shows again in a moment.
#[derive(Default)]
struct Sight {
    viewer: Option<Viewer>,
    /// What it was told of its place, and where its composition stood then.
    output: Option<pm_engine_service::Output>,
    at: Option<Bounds<Pixels>>,
    /// The picture on screen and since when.
    picture: Option<(ScreenPicture, Instant)>,
}
impl Sight {
    fn of(viewer: &Viewer) -> Self {
        Self { viewer: Some(viewer.clone()), ..Self::default() }
    }
    fn is_of(&self, viewer: &Viewer) -> bool {
        self.viewer.as_ref().map(Viewer::identity) == Some(viewer.identity())
    }
    /// A window on a new device can't paint the picture it had.
    fn fits(&mut self, device: &gpui_wgpu::wgpu::Device) {
        if self.picture.as_ref().is_some_and(|(old, _)| old.device != *device) {
            self.picture = None;
        }
    }
    /// Has the picture drawn for its place from now on.
    fn place(&mut self, place: &ViewerPlace, scale: f64) -> Option<pm_engine_service::Output> {
        self.at = Some(canvas_of(place, scale));
        // Zoomed past its slot, the picture is a window onto the canvas.
        let output = pm_engine_service::Output {
            width: place.pixels[0],
            height: place.pixels[1],
            display: 0,
            headroom: 1.,
            crop: place.crop.map(
                |[x, y, canvas_width, canvas_height]| pm_engine_service::Crop {
                    x,
                    y,
                    canvas_width,
                    canvas_height,
                },
            ),
        };
        let viewer = self.viewer.as_ref()?;
        if self.output.replace(output) == Some(output) {
            return None;
        }
        let _ = viewer.configure(output);
        Some(output)
    }
    fn paint(&self, canvas: Bounds<Pixels>, window: &mut Window) {
        if let Some((picture, _)) = &self.picture {
            let o = &picture.output;
            let pixels = size(DevicePixels(o.width as i32), DevicePixels(o.height as i32));
            window.paint_texture(part_of(canvas, o), picture.texture.clone(), pixels);
        }
    }
}

/// What the time in the interface says.
struct Shown {
    seconds: f64,
    code: String,
    playing: bool,
    easing: Option<playhead::EasingOverlay>,
}

struct Stage {
    controller: WeakEntity<Controller>,
    views: [EntityId; 2],
    wake: Wake,
    /// A frame is asked for, and when the last one ran.
    asked: bool,
    ran: Instant,
    /// Host seconds of the last frame, and how far frames are apart.
    frame: Option<f64>,
    interval: f64,
    /// Where the next frame will be seen: not yet told the engine.
    phase: Option<(f64, f64)>,
    /// The editor's own picture, a watcher's video, and whether that is the
    /// one in front, with what stands in for it.
    own: Sight,
    film: Sight,
    front: bool,
    small: Option<Small>,
    /// What the viewer that is looked at last said.
    clock: Option<ClockSample>,
    playing: bool,
    /// The same of the editor's own viewer, as the app is told.
    ran_own: bool,
    wants_display: bool,
    /// Since when a newer picture of the editor's own waits.
    waits: Option<(pm_protocol::common::Ticks, Instant)>,
    placeholder: Option<Poster>,
    placeholder_shows: bool,
    shown: Option<Shown>,
    /// Where the open edit's timeline has its time, from its panel's corner.
    time_slot: Cell<Option<Bounds<Pixels>>>,
    meter: playhead::AudioMeter,
    told: Told,
}
/// What the rest of the app last heard.
#[derive(Default)]
struct Told {
    easing_skim: Option<Ticks>,
    updates: ViewerUpdates,
    /// Since when sound plays that no device takes, and whether it was said.
    unheard: Option<(Instant, bool)>,
    playing: Option<bool>,
    /// The playhead as extensions last heard it (`time`), and when.
    time: Option<(f64, Instant)>,
    activity: Option<i64>,
    activity_gen: Arc<AtomicU64>,
}

/// A playing picture this old is no longer what the time goes by.
const STALLED: Duration = Duration::from_millis(500);
/// The time to show over the picture of the frame that starts at `picture`:
/// the clock's as long as it is in that frame, else the end of the frame it
/// is nearest to. That also holds where a loop begins again, or a jump lands:
/// the picture says what is seen. One that has stood for `age` (a stall) no
/// longer holds the time.
fn over_picture(clock: i64, picture: Option<(i64, Duration)>, rate: pm_time::Rate) -> i64 {
    let Some((start, _)) = picture.filter(|(_, age)| *age < STALLED) else {
        return clock;
    };
    let next = rate
        .frame_start(rate.frame_of(start) + 1)
        .unwrap_or(start + 1);
    clock.clamp(start, (next - 1).max(start))
}

/// A sentence in the middle of `slot`, where its picture would be.
fn say_in(
    slot: Bounds<Pixels>,
    why: &str,
    size: f32,
    tokens: &pm_design::Tokens,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let ty = &tokens.typography;
    let run = gpui::TextRun {
        len: why.len(),
        font: gpui::font(pm_design::TEXT_FONT),
        color: gpui::rgb_to_hsla(rgb(tokens.colors.secondary)),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let (tall, wide) = (px((size * ty.dense_leading).ceil()), slot.size.width.min(px(360.)) - px(32.));
    let text = window.text_system().shape_text(why.to_owned(), px(size), &[run], Some(wide), None);
    let Ok(text) = text else { return };
    let room = Bounds::centered_at(slot.center(), gpui::size(wide, text.size(tall).height));
    let _ = text.paint(room.origin, tall, gpui::TextAlign::Center, Some(room), window, cx);
}

impl Stage {
    /// Before a frame of the window (`frame`), or when the engine or the app
    /// has news: whether the next frame is wanted too.
    fn tick(
        &mut self,
        frame: bool,
        v: &mut Controller,
        window: &mut Window,
        cx: &mut Context<Controller>,
    ) -> bool {
        if frame {
            let now = trace::now();
            let apart = self.frame.replace(now).map_or(0., |last| now - last);
            // A frame that was missed says nothing about how far they are.
            if (0.002..self.interval * 1.5).contains(&apart) {
                self.interval += (apart - self.interval) * 0.1;
            }
            self.phase = Some((now + self.interval, self.interval));
        }
        v.sync_easing_preview(cx);
        // A watcher's video, or the editor's own picture.
        let film = flip::shows_film(v);
        let Some(viewer) = flip::viewer(v).cloned() else {
            // A closed project (Home stays in the window) leaves no playhead.
            (self.own, self.film) = Default::default();
            (self.front, self.small) = (false, None);
            (self.clock, self.waits, self.shown) = (None, None, None);
            self.placeholder = None;
            return false;
        };
        if !flip::film(v).is_some_and(|viewer| self.film.is_of(viewer)) {
            self.film = Sight::default();
        }
        if film && !self.film.is_of(&viewer) {
            self.film = Sight::of(&viewer);
        } else if !film && !self.own.is_of(&viewer) {
            self.bind(&viewer, v, cx);
        }
        let seen = self.phase;
        // Busy: the time runs on by the last clock, and the engine is asked
        // again with the next frame.
        let heard = viewer.try_playback_tick(self.phase);
        let busy = heard.is_none();
        let mut falls = false;
        if let Some(sample) = heard {
            self.phase = None;
            falls = self.hear(&sample, film, v, cx);
        }
        let held = if film {
            self.pick_film(&viewer, v, window);
            false
        } else {
            self.pick(&viewer, v, window)
        };
        let turns = self.turn(v);
        self.place_time(seen.map(|(at, _)| at), v, cx);
        self.placeholder_shows = !crate::panels::ghost_shows(v, "viewer");
        // Nothing else tells when 3D has waited long enough to say so.
        let prepares = pm_engine_service::preparing::lasts().is_some();
        busy || held || falls || prepares || turns || self.wants_display
    }

    fn bind(&mut self, viewer: &Viewer, v: &mut Controller, cx: &mut Context<Controller>) {
        self.told.easing_skim = None;
        self.own = Sight::of(viewer);
        (self.waits, self.clock) = (None, None);
        // The opening project's last picture stands in until its first frame,
        // also across a viewer bound again for the same document before that
        // frame (PM-384).
        let doc = v.published.as_ref().map(|p| p.snapshot.doc_id);
        let poster = v.viewer_poster.take();
        if placeholder_kept(
            self.placeholder.as_ref().map(|p| p.doc_id),
            poster.is_some(),
            doc,
        ) {
            return;
        }
        self.placeholder = None;
        let Some((poster, doc_id)) = poster.zip(doc) else {
            return;
        };
        let picture = read(poster, Some(self.wake.clone()), cx);
        self.placeholder = Some(Poster { doc_id, picture });
    }

    /// Takes in what the engine says and passes it on; whether the meter
    /// still falls.
    fn hear(
        &mut self,
        sample: &PlaybackTick,
        film: bool,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) -> bool {
        let status = &sample.status;
        if !film {
            self.hear_own(sample, v, cx);
        }
        self.wants_display = status.wants_display;
        self.clock = if flip::is_on(v) {
            flip::tick(v, sample, status.clock, cx).or(self.clock)
        } else {
            if self.has_drawn(status) {
                flip::own_drew(v, sample);
            }
            status.clock
        };
        self.playing = false;
        if let Some(clock) = self.clock {
            // Shuttling is a run too: the live timecode shows at every speed.
            self.playing = status.wants_display && clock.state != TransportState::Stopped;
            let playing = if film { sample.playing } else { self.ran_own };
            if !film {
                v.sync_easing_skim(&mut self.told.easing_skim, self.playing || playing, cx);
            }
            self.tell_time(&clock, playing, film, v, cx);
        }
        let peaks = meter_peaks(status);
        self.say_unheard(status.audio_without_device, peaks, v, cx);
        let Some(timeline) = flip::timeline(v).cloned() else {
            return false;
        };
        self.meter.step(
            peaks,
            self.playing,
            timeline.read(cx).audio_meter_reset_gen(),
        )
    }
    /// Whether the window has the picture of the frame the engine last drew.
    fn has_drawn(&self, status: &pm_engine_service::ViewerStatus) -> bool {
        status.frame.as_ref().is_some_and(|frame| {
            self.own.picture.as_ref().is_some_and(|(p, _)| {
                (p.stamp.doc_id, p.stamp.revision, p.time)
                    == (frame.stamp.doc_id, frame.stamp.revision, frame.time)
            })
        })
    }

    /// What is of the editor's own edit alone.
    fn hear_own(
        &mut self,
        sample: &PlaybackTick,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) {
        let status = &sample.status;
        let frame = status.frame.as_ref();
        let doc = v.published.as_ref().map(|p| p.snapshot.doc_id);
        let ours = frame.filter(|f| Some(f.stamp.doc_id) == doc);
        if ours.is_some_and(|f| f.gpu_ok && f.completion_host_seconds.is_some()) {
            v.pro_media.first_frame_ready();
        }
        self.told.updates.frame(status, v, cx);
        // The front window's restored project is on screen: the other
        // restored windows open theirs now.
        if ours.is_some() {
            v.release_front();
        }
        report_layer_failures(status, v);
        self.told.updates.say(sample, v, cx);
        self.ran_own = false;
        if let Some(clock) = status.clock {
            self.ran_own = v.watch_run(&clock, sample);
            v.flush_change_cards(cx);
        }
    }

    /// A computer without a sound device plays in silence: said once, when
    /// there is something to hear. A device takes a moment to open.
    fn say_unheard(
        &mut self,
        without_device: bool,
        peaks: Option<[f64; 2]>,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) {
        let said = self.told.unheard.is_some_and(|(_, said)| said);
        if !without_device || !(self.playing || said) {
            self.told.unheard = None;
            return;
        }
        if peaks.is_none_or(|p| p.iter().all(|p| *p <= 0.)) {
            return;
        }
        let (since, said) = self.told.unheard.get_or_insert((Instant::now(), false));
        if !*said && since.elapsed() > Duration::from_secs(1) {
            *said = true;
            v.note("No sound device found. Playing without sound.".into(), cx);
        }
    }

    /// Extensions hear of the transport, and caches go once it rests.
    fn tell_time(
        &mut self,
        clock: &ClockSample,
        playing: bool,
        film: bool,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) {
        let ticks = clock.media_time.get();
        let told = &mut self.told;
        let turned = !film && told.playing.replace(playing) != Some(playing);
        if told.activity.replace(ticks) != Some(ticks) || playing || turned {
            let now = told.activity_gen.fetch_add(1, Ordering::AcqRel) + 1;
            if !playing {
                rest_when_idle(told.activity_gen.clone(), now, cx);
            }
        }
        if turned {
            playback_event(v, clock, playing);
        }
        time_event(v, clock, playing, film, &mut told.time);
    }

    /// Takes the engine's newest picture, with the outline that belongs to
    /// it; whether one waits for what the panels draw with it.
    fn pick(&mut self, viewer: &Viewer, v: &Controller, window: &Window) -> bool {
        let Some(context) = gpui_wgpu::WgpuContextHandle::from_window(window) else {
            return false;
        };
        self.own.fits(context.device());
        let Some(new) = viewer.screen_picture(context.device()) else {
            return false;
        };
        if self
            .own
            .picture
            .as_ref()
            .is_some_and(|(old, _)| Arc::ptr_eq(&old.texture, &new.texture))
        {
            return false;
        }
        let since = match self.waits {
            Some((time, since)) if time == new.time => since,
            _ => self.waits.insert((new.time, Instant::now())).1,
        };
        if !v
            .gizmo_lock
            .takes(new.stamp, new.time.get(), since.elapsed())
        {
            return true;
        }
        if self
            .placeholder
            .as_ref()
            .is_some_and(|p| p.doc_id == new.stamp.doc_id)
        {
            self.placeholder = None;
        }
        v.frame_facts.drew(new.time);
        (self.own.picture, self.waits) = (Some((new, Instant::now())), None);
        false
    }
    /// The same of a watcher's video, which nothing is drawn over that would
    /// have to fit it.
    fn pick_film(&mut self, viewer: &Viewer, v: &Controller, window: &Window) {
        let Some(context) = gpui_wgpu::WgpuContextHandle::from_window(window) else {
            return;
        };
        self.film.fits(context.device());
        let old = self.film.picture.as_ref();
        if let Some(new) = viewer.screen_picture(context.device())
            && old.is_none_or(|(old, _)| !Arc::ptr_eq(&old.texture, &new.texture))
        {
            v.frame_facts.drew(new.time);
            self.film.picture = Some((new, Instant::now()));
        }
    }
    /// Has the side be in front that is looked at, as soon as there is
    /// something of it to see; whether that is still to come.
    fn turn(&mut self, v: &Controller) -> bool {
        if !flip::covers(v) {
            (self.front, self.small) = (false, None);
            return false;
        }
        if !flip::is_on(v) {
            // On the way back: what is there stays until the editor's own
            // picture is the one of the edit as it is now.
            return true;
        }
        if let Some(small) = flip::small(v) {
            // The one until now stays while this one is read, which wakes.
            self.small = small.shows().or(self.small.take());
            self.front |= self.small.is_some();
            return false;
        }
        let begins = |(picture, _): &(ScreenPicture, _)| flip::begins_with(v, picture.time);
        if (!self.front || self.small.is_some()) && self.film.picture.as_ref().is_some_and(begins) {
            (self.front, self.small) = (true, None);
        }
        !self.front || self.small.is_some()
    }

    /// The time the head and the times show: with a run, that of the picture
    /// picked. Scrubbing the ruler, where the pointer asked: the viewer's
    /// clock lands with its picture, which may come later (PM-310).
    fn place_time(&mut self, seen: Option<f64>, v: &mut Controller, cx: &mut Context<Controller>) {
        let Some(clock) = self.clock else {
            self.shown = None;
            return;
        };
        let playing = self.playing;
        let looks = flip::is_on(v);
        let asked = (v.builtins.scrubbing && !looks)
            .then_some(v.builtins.scrub_time)
            .flatten();
        let clock = scrub_shown(clock, playing, asked);
        let ticks = clock.media_time_at(shown_at(&clock, seen, playing)).get();
        let sight = if looks { &self.film } else { &self.own };
        let picture = sight
            .picture
            .as_ref()
            .filter(|_| playing)
            .map(|(p, since)| (p.time.get(), since.elapsed()));
        let (_, rate) = flip::measures(v);
        let ticks = over_picture(ticks, picture, rate);
        let seconds = ticks as f64 / TICKS_PER_SECOND as f64;
        let format = pm_time::timecode::TimecodeFormat::for_rate(rate);
        let easing = flip::timeline(v).cloned().and_then(|t| {
            let covered = meter_covered(v, &t, v.builtins.timeline_place, cx);
            t.update(cx, |t, cx| {
                t.set_native_audio_meter(true);
                t.set_audio_meter_covered(covered, cx);
                if playing {
                    t.follow_playhead(seconds, cx);
                }
                t.easing_playback(seconds, playing, cx)
            })
        });
        self.shown = Some(Shown {
            seconds,
            code: format.format(rate.frame_of(ticks)).to_string(),
            playing,
            easing,
        });
    }

    /// The picture, its outline and the box over it, in the viewer's slot.
    fn paint_under(&mut self, window: &mut Window, cx: &mut gpui::App) {
        let Some(controller) = self.controller.upgrade() else {
            return;
        };
        let v = controller.read(cx);
        let scale = f64::from(window.scale_factor());
        let host = v.host.borrow();
        let Some(place) = host.viewer_place(scale) else {
            return;
        };
        let slot = bounds(place.slot);
        let surround = rgb(host.tokens.viewer_surround());
        window.paint_quad(PaintQuad::new(slot).background(surround));
        // The side that is looked at has the place. Until it is in front, the
        // other stays where it was.
        let looks = flip::is_on(v);
        let has = if looks { &mut self.film } else { &mut self.own };
        if let Some(output) = has.place(&place, scale) {
            v.main_output.set(Some(output));
        }
        let sight = if self.front { &self.film } else { &self.own };
        if self.own.viewer.is_none() {
            return;
        }
        let canvas = sight.at.unwrap_or_else(|| canvas_of(&place, scale));
        let mut says = None;
        window.with_content_mask(
            Some(ContentMask {
                bounds: slot,
                ..Default::default()
            }),
            |window| {
                if let Some((colour, width)) = v.builtins.frame_outline.0 {
                    let frame = canvas.dilate(px(width));
                    window.paint_quad(PaintQuad::new(frame).background(rgb(colour)));
                }
                match self.small.as_ref().filter(|_| self.front) {
                    Some(Small::Picture(picture, part)) => {
                        paint_part(canvas, picture, *part, window);
                    }
                    Some(Small::Empty(why)) => {
                        window.paint_quad(PaintQuad::new(canvas).background(rgb(host.tokens.colors.fill_strong)));
                        says = Some(*why);
                    }
                    None => sight.paint(canvas, window),
                }
                if self.front {
                    return;
                }
                if let Some(poster) = self.placeholder.as_ref().filter(|_| self.placeholder_shows)
                    && let Some(Some(poster)) = poster.picture.get()
                {
                    paint_part(canvas, poster, [0., 0., 1., 1.], window);
                }
                if !looks {
                    v.gizmo_lock.paint(canvas, window);
                }
            },
        );
        let (none, tokens) = (sight.viewer.as_ref().and_then(Viewer::no_picture), host.tokens.clone());
        drop(host);
        let size = &tokens.typography;
        if let Some(why) = says {
            say_in(canvas, why, size.body, &tokens, window, cx);
        } else if let Some(why) = none {
            say_in(slot, why, size.minimum, &tokens, window, cx);
        }
    }

    /// The playhead, the times, the skimmer and the meter, where the panels
    /// stand in this very frame.
    fn paint_over(&self, window: &mut Window, cx: &mut gpui::App) {
        let (Some(shown), Some(controller)) = (&self.shown, self.controller.upgrade()) else {
            return;
        };
        let v = controller.read(cx);
        let host = v.host.borrow();
        let tokens = host.tokens.clone();
        let metrics = tokens.metrics;
        let scale = f64::from(window.scale_factor());
        let timeline = flip::timeline(v).cloned();
        let place = v.builtins.timeline_place;
        let scoped = v.published.as_ref().is_some_and(|p| {
            v.builtins
                .timeline_style_scope
                .as_ref()
                .is_some_and(|(doc, _)| *doc == p.snapshot.doc_id)
        });
        let style = if scoped {
            v.builtins.timecode_style
        } else {
            Default::default()
        };
        let written = style.size.unwrap_or_else(|| {
            v.builtins
                .timeline_chrome
                .timecode_size
                .map_or(tokens.typography.timecode, |n| n as f32)
        });
        let weight = style.weight.unwrap_or(500.);
        let ink = gpui::rgb_to_hsla(rgb(style.color.unwrap_or(tokens.colors.text)));
        let slot = styled_timecode_slot(&tokens, written, weight);
        // The head draws in the timeline's own tokens (its scopes, a look's
        // playhead and the timeline chrome), as paused.
        let own = v
            .builtins
            .timeline_tokens
            .clone()
            .unwrap_or_else(|| tokens.panel("timeline"));
        let column = timeline
            .as_ref()
            .map_or(0., |t| t.read(cx).time_mapping().2);
        let views = &v.builtins.views;
        let mut times = vec![];
        if column > 0.5
            && let Some((r, _)) = place
            && let Some(at) = {
                let head = point(px(r.x), px(r.y));
                if flip::is_on(v) {
                    // A watcher's timeline has no slot of its own: the time
                    // stays where the open edit's shows it, as far as the
                    // outline is wide enough.
                    let at = self.time_slot.get().map(|at| at + head);
                    at.filter(|at| f32::from(at.left()) + slot.w <= r.x + column as f32)
                } else {
                    let at = views.get("timeline").and_then(|view| {
                        view.read(cx)
                            .timeline_timecode_bounds(px(r.x + r.w), px(slot.w))
                    });
                    self.time_slot.set(at.map(|at| at - head));
                    at
                }
            }
        {
            let left = (at.center().x - px(slot.w / 2.)).max(at.left());
            times.push(point(left, at.center().y - px(slot.h / 2.)));
        }
        let hidden = v.builtins.hidden_panel_headers.contains("viewer")
            || pm_shell::view::panel_header_hidden(&v.extensions.v4_header_mods, "viewer");
        let bar = v.builtins.viewer_place.filter(|_| !hidden);
        // With a timeline on screen its head shows the time: the viewer shows
        // none.
        let elsewhere = place.is_some() || v.timeline_shown == Some(true);
        if let Some(b) =
            bar.filter(|_| viewer_readout_shown(true, hidden, shown.playing, elsewhere))
        {
            times.push(point(
                px(b.x + metrics.inset),
                px(b.y + (metrics.header - slot.h) / 2.),
            ));
        }
        let mut covers: Vec<_> = timeline
            .as_ref()
            .and_then(|t| t.read(cx).covers())
            .into_iter()
            .collect();
        covers.extend(
            v.builtins
                .natives
                .cover()
                .map(|at| (at, metrics.popover_radius)),
        );
        let covers: Vec<_> = covers.into_iter().map(|(at, _)| rect(at)).collect();
        let popup = shown.easing.as_ref().filter(|_| place.is_some());
        let popups = popup
            .into_iter()
            .flat_map(|e| [Some(e.popup), e.button])
            .flatten()
            .map(rect);
        let tracks: Vec<_> = covers.iter().copied().chain(popups).collect();
        // It runs to the panel's foot, short of it only where the panel's own
        // corner curves in.
        let head = place.zip(timeline.as_ref()).and_then(|((r, y), t)| {
            let t = t.read(cx);
            let offset = t.shown_x(shown.seconds);
            let corner = offset > f64::from(r.w - metrics.inset);
            let foot = (t.bar_height() as f32).max(if corner {
                metrics.inset
            } else {
                metrics.border
            });
            let tall = f64::from((r.h - y - foot).max(0.));
            let (x, top) = (f64::from(r.x) + offset, f64::from(r.y + y));
            (offset >= column && offset <= f64::from(r.w)).then(|| {
                let ruler = f64::from(own.metrics.ruler);
                let head = playhead::head(&own.playhead(), x, top, ruler, tall, scale);
                (head, t.graph_marks(shown.seconds))
            })
        });
        let skimmer = place.zip(timeline.as_ref()).and_then(|((r, y), t)| {
            let (x, code) = t.read(cx).skimmer_mark()?;
            Some((
                f64::from(r.x) + x,
                (f64::from(r.y + y), f64::from(r.y + r.h)),
                code,
            ))
        });
        let meter = place.zip(
            timeline
                .as_ref()
                .and_then(|t| t.read(cx).audio_meter_rect()),
        );
        drop(host);
        let rate = v.live_rate(v.frame_facts.drawn.get().count).map(|(text, room)| {
            let run = room.style.to_run(text.len());
            let line = window.text_system().shape_line(text.into(), room.size, &[run]);
            let at = point(room.bounds.right() - line.width(), room.bounds.top());
            (line, at, f32::from(room.bounds.size.height))
        });

        clear_of(&covers, window, cx, |window, cx| {
            let line = playhead::figures(&shown.code, written, weight, ink, window.text_system());
            for at in &times {
                if let Some(ground) = style.background {
                    let ground = PaintQuad::new(Bounds::new(*at, size(px(slot.w), px(slot.h))))
                        .background(rgb(ground));
                    window.paint_quad(ground);
                }
                playhead::write(&line, *at, slot.h, window, cx);
            }
            if let Some((line, at, tall)) = &rate {
                playhead::write(line, *at, *tall, window, cx);
            }
            if let Some(((r, y), at)) = meter {
                self.meter.paint(
                    point(px(r.x + at.x as f32), px(r.y + y + at.y as f32)),
                    window,
                );
            }
            if let Some((x, body, code)) = &skimmer {
                playhead::paint_skimmer(*x, *body, code, &tokens, window, cx);
            }
            if let Some(needle) = popup.and_then(|e| e.line) {
                playhead::paint_needle(needle, &own, window);
            }
        });
        if let Some((head, marks)) = head {
            clear_of(&tracks, window, cx, |window, cx| {
                playhead::paint_head(head, &own, window);
                playhead::paint_marks(&marks, &tokens, window, cx);
            });
        }
    }
}

fn bounds(r: layout::Rect) -> Bounds<Pixels> {
    Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)))
}
fn rect(b: Bounds<Pixels>) -> layout::Rect {
    let [x, y, w, h] = [b.left(), b.top(), b.size.width, b.size.height].map(f32::from);
    layout::Rect { x, y, w, h }
}
/// Paints with `covers` left clear.
fn clear_of(
    covers: &[layout::Rect],
    window: &mut Window,
    cx: &mut gpui::App,
    paint: impl Fn(&mut Window, &mut gpui::App),
) {
    let size = window.viewport_size();
    let all = layout::Rect {
        x: 0.,
        y: 0.,
        w: size.width.into(),
        h: size.height.into(),
    };
    for part in layout::outside(all, covers) {
        window.with_content_mask(
            Some(ContentMask {
                bounds: bounds(part),
                ..Default::default()
            }),
            |window| paint(window, cx),
        );
    }
}
/// The whole composition, in the window's points: what the slot shows of it
/// may be a part.
fn canvas_of(place: &ViewerPlace, scale: f64) -> Bounds<Pixels> {
    let shown = bounds(place.picture) + point(px(place.slot.x), px(place.slot.y));
    let Some(crop) = place.crop else { return shown };
    let [x, y, w, h] = crop.map(|side| px((f64::from(side) / scale) as f32));
    Bounds::new(shown.origin - point(x, y), size(w, h))
}
/// Where a picture drawn for `output` stands on the composition in `canvas`:
/// also one of an older zoom, so that what is over it fits it.
fn part_of(canvas: Bounds<Pixels>, output: &pm_engine_service::Output) -> Bounds<Pixels> {
    let Some(crop) = output.crop else {
        return canvas;
    };
    let share = |part: u32, whole: u32| part as f32 / whole.max(1) as f32;
    let (across, down) = (canvas.size.width, canvas.size.height);
    Bounds::new(
        canvas.origin
            + point(
                across * share(crop.x, crop.canvas_width),
                down * share(crop.y, crop.canvas_height),
            ),
        size(
            across * share(output.width, crop.canvas_width),
            down * share(output.height, crop.canvas_height),
        ),
    )
}

/// Where `part` of a picture of `all` pixels stands in the middle of `canvas`,
/// as large as there is room for, and where all of it would be then.
fn part_in(
    canvas: Bounds<Pixels>,
    all: gpui::Size<f32>,
    part: [f64; 4],
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let [x, y, w, h] = part.map(|side| side as f32);
    let pixels = size(all.width * w, all.height * h);
    let fits = (f32::from(canvas.size.width) / pixels.width)
        .min(f32::from(canvas.size.height) / pixels.height);
    let at = Bounds::centered_at(canvas.center(), pixels.map(|side| px(side * fits)));
    let all = all.map(|side| side * fits);
    let begins = at.origin - point(px(all.width * x), px(all.height * y));
    (at, Bounds::new(begins, all.map(px)))
}
/// `part` of a picture, as large as `canvas` has room for it.
fn paint_part(canvas: Bounds<Pixels>, picture: &Arc<RenderImage>, part: [f64; 4], window: &mut Window) {
    let (at, whole) = part_in(canvas, picture.size(0).map(|side| i32::from(side) as f32), part);
    window.with_content_mask(
        Some(ContentMask {
            bounds: at,
            ..Default::default()
        }),
        |window| {
            let square = Corners::default();
            let _ = window.paint_image(whole, whole, square, 0., picture.clone(), 0, false);
        },
    );
}
/// The picture and its box.
struct Under(Rc<RefCell<Stage>>);
impl Render for Under {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let stage = self.0.clone();
        let paint = move |_, _, window: &mut Window, cx: &mut gpui::App| {
            stage.borrow_mut().paint_under(window, cx)
        };
        div()
            .size_full()
            .child(canvas(|_, _, _| (), paint).size_full())
    }
}
/// The playhead, the times and the meters.
struct Over(Rc<RefCell<Stage>>);
impl Render for Over {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let stage = self.0.clone();
        let paint = move |_, _, window: &mut Window, cx: &mut gpui::App| {
            stage.borrow().paint_over(window, cx)
        };
        div()
            .size_full()
            .child(canvas(|_, _, _| (), paint).size_full())
    }
}

/// One tick, and the frame after it as long as something moves.
fn run(stage: &Rc<RefCell<Stage>>, frame: bool, window: &mut Window, cx: &mut gpui::App) {
    let mut s = stage.borrow_mut();
    if frame {
        s.asked = false;
    } else if s.asked && s.ran.elapsed() < Duration::from_millis(100) {
        // The frame asked for hears of it. A window that isn't seen gets none.
        return;
    }
    s.ran = Instant::now();
    let Some(controller) = s.controller.upgrade() else {
        return;
    };
    let again = controller.update(cx, |v, cx| s.tick(frame, v, window, cx));
    for view in s.views {
        cx.notify(view);
    }
    if again && !s.asked {
        s.asked = true;
        let stage = stage.clone();
        window.on_next_frame(move |window, cx| run(&stage, true, window, cx));
    } else if !again {
        s.frame = None;
    }
}

pub fn install(entity: &Entity<Controller>, cx: &mut gpui::App) {
    TEXT.with(|text| {
        text.get_or_init(|| WindowTextSystem::new(cx.text_system().clone()));
    });
    let (wake, woken) = async_channel::bounded(1);
    // Home placing or lifting its cover moves the playhead without a tick.
    entity.update(cx, |v, _| v.playback_wake = Some(wake.clone()));
    let (host, notifications) = {
        let v = entity.read(cx);
        (v.host.clone(), v.engine.notifications())
    };
    let news = wake.clone();
    cx.spawn(async move |_| {
        while notifications.recv().await.is_ok() {
            if news.send(()).await.is_err() {
                break;
            }
        }
    })
    .detach();
    let stage = Rc::new(RefCell::new(Stage {
        controller: entity.downgrade(),
        views: [entity.entity_id(); 2],
        wake,
        asked: false,
        ran: Instant::now(),
        frame: None,
        interval: 1. / 60.,
        phase: None,
        own: Default::default(),
        film: Default::default(),
        front: false,
        small: None,
        clock: None,
        playing: false,
        ran_own: false,
        wants_display: false,
        waits: None,
        placeholder: None,
        placeholder_shows: false,
        shown: None,
        time_slot: Cell::default(),
        meter: Default::default(),
        told: Default::default(),
    }));
    let (under, over) = (
        cx.new(|_| Under(stage.clone())),
        cx.new(|_| Over(stage.clone())),
    );
    stage.borrow_mut().views = [under.entity_id(), over.entity_id()];
    let window: AnyWindowHandle = host.borrow().window.handle();
    host.borrow_mut().set_overlay(under.into(), over.into());
    let controller = entity.downgrade();
    cx.spawn(async move |cx| {
        while woken.recv().await.is_ok() && controller.upgrade().is_some() {
            let _ = window.update(cx, |_, window, cx| run(&stage, false, window, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time over a playing picture is always one of that picture's frame.
    #[test]
    fn the_time_shown_is_of_the_picture_shown() {
        let young = Duration::from_millis(40);
        for rate in [pm_time::Rate::FPS_24, pm_time::Rate::FPS_23_976] {
            let start = |n| rate.frame_start(n).unwrap();
            for ahead in [-TICKS_PER_SECOND / 5, -1, 0, 1, TICKS_PER_SECOND / 5] {
                let shown = over_picture(start(40) + ahead, Some((start(40), young)), rate);
                assert_eq!(rate.frame_of(shown), 40, "{ahead}");
            }
            // A loop: the first picture is seen before the clock is back, or after.
            for (clock, picture) in [(143, 0), (0, 143)] {
                let shown = over_picture(start(clock), Some((start(picture), young)), rate);
                assert_eq!(rate.frame_of(shown), picture);
            }
        }
        let rate = pm_time::Rate::FPS_24;
        let stalled = 9 * TICKS_PER_SECOND;
        assert_eq!(
            over_picture(stalled, Some((0, STALLED)), rate),
            stalled,
            "a stall runs on"
        );
        assert_eq!(over_picture(7, None, rate), 7);
    }

    /// One small frame of a sheet of them fills the viewer, and no other.
    #[test]
    fn a_part_of_a_picture_stands_where_all_of_one_would() {
        let of = |x, y, w, h| bounds(layout::Rect { x, y, w, h });
        // Four across and two down, each of 200 by 150.
        let part = [0.25, 0.5, 0.25, 0.5];
        let (at, whole) = part_in(of(10., 20., 500., 300.), size(800., 300.), part);
        assert_eq!(at, of(60., 20., 400., 300.));
        assert_eq!(whole, of(-340., -280., 1600., 600.));
    }

    /// A picture of an older zoom stands on its own part of the composition.
    #[test]
    fn a_cropped_picture_stands_where_its_part_is() {
        let slot = layout::Rect {
            x: 100.,
            y: 50.,
            w: 400.,
            h: 200.,
        };
        let place = ViewerPlace {
            slot,
            picture: layout::Rect {
                x: 0.,
                y: 0.,
                ..slot
            },
            pixels: [500, 250],
            crop: Some([250, 125, 1000, 500]),
            corners: [0.; 2],
        };
        let canvas = canvas_of(&place, 1.25);
        assert_eq!(
            rect(canvas),
            layout::Rect {
                x: -100.,
                y: -50.,
                w: 800.,
                h: 400.
            }
        );
        let crop = |crop| pm_engine_service::Output {
            width: 500,
            height: 250,
            display: 0,
            headroom: 1.,
            crop,
        };
        let part = pm_engine_service::Crop {
            x: 250,
            y: 125,
            canvas_width: 1000,
            canvas_height: 500,
        };
        assert_eq!(rect(part_of(canvas, &crop(Some(part)))), slot);
        assert_eq!(part_of(canvas, &crop(None)), canvas);
    }
}
