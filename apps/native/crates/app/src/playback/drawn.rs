//! The transport's feed where the interface is drawn by GPUI. Two small views
//! are all that is drawn while playing: one under the panels, the picture and
//! its box, and one over them, the playhead, the times and the meters. Before
//! each frame [`run`] picks the engine's newest picture, and both views paint
//! what belongs to it, so all of them are of one frame of the composition.
use super::*;
use crate::playhead;
use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, ContentMask, Context, Corners, DevicePixels, Entity,
    EntityId, IntoElement, PaintQuad, ParentElement as _, Pixels, Render, RenderImage, Styled as _,
    WeakEntity, Window, WindowTextSystem, canvas, div, point, px, rgb, size,
};
use pm_engine_service::{PlaybackTick, Viewer, screen::ScreenPicture, trace};
use pm_protocol::clock::{ClockSample, TransportState};
use pm_shell::{ViewerPlace, layout};
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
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

/// The picture a project's viewer shows from when its viewer is bound until
/// its first real frame (PM-384), as the viewer fits it.
struct Placeholder {
    doc_id: u64,
    /// Once it is read.
    picture: Rc<OnceCell<Arc<RenderImage>>>,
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
    wake: async_channel::Sender<()>,
    /// A frame is asked for, and when the last one ran.
    asked: bool,
    ran: Instant,
    /// Host seconds of the last frame, and how far frames are apart.
    frame: Option<f64>,
    interval: f64,
    /// Where the next frame will be seen: not yet told the engine.
    phase: Option<(f64, f64)>,
    /// The viewer bound, what it was told of its place, and what it last said.
    viewer: Option<Viewer>,
    output: Option<pm_engine_service::Output>,
    clock: Option<ClockSample>,
    playing: bool,
    wants_display: bool,
    /// The picture on screen and since when, and since when a newer one waits.
    picture: Option<(ScreenPicture, Instant)>,
    waits: Option<(pm_protocol::common::Ticks, Instant)>,
    placeholder: Option<Placeholder>,
    placeholder_shows: bool,
    shown: Option<Shown>,
    meter: playhead::AudioMeter,
    told: Told,
}
/// What the rest of the app last heard.
#[derive(Default)]
struct Told {
    easing_skim: Option<Ticks>,
    /// The viewer's last status line shown (an error, or what a frame leaves
    /// out): set when it changes, cleared only while no other message
    /// replaced it.
    line: Option<String>,
    /// Since when sound plays that no device takes, and whether it was said.
    unheard: Option<(Instant, bool)>,
    notice: ExtensionNotice,
    studio: Option<(
        Option<pm_engine_service::StudioRender>,
        Option<pm_engine_service::studio::RefineProgress>,
        pm_engine_service::ExportEstimateState,
        u64,
    )>,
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
        let Some(viewer) = v.viewer.clone() else {
            // A closed project (Home stays in the window) leaves no playhead.
            (self.viewer, self.output, self.clock) = (None, None, None);
            (self.picture, self.waits, self.shown) = (None, None, None);
            self.placeholder = None;
            return false;
        };
        if self.viewer.as_ref().map(Viewer::identity) != Some(viewer.identity()) {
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
            falls = self.hear(&sample, v, cx);
        }
        let held = self.pick(&viewer, v, window);
        self.place_time(seen.map(|(at, _)| at), v, cx);
        self.placeholder_shows = !crate::panels::ghost_shows(v, "viewer");
        // Nothing else tells when 3D has waited long enough to say so.
        let prepares = pm_engine_service::preparing::lasts().is_some();
        busy || held || falls || prepares || self.wants_display
    }

    fn bind(&mut self, viewer: &Viewer, v: &mut Controller, cx: &mut Context<Controller>) {
        self.told.easing_skim = None;
        self.viewer = Some(viewer.clone());
        (self.picture, self.waits, self.output, self.clock) = (None, None, None, None);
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
        let picture = Rc::<OnceCell<_>>::default();
        self.placeholder = Some(Placeholder {
            doc_id,
            picture: picture.clone(),
        });
        let read = cx.background_spawn(async move {
            let mut picture = image::open(poster).ok()?.into_rgba8();
            for p in picture.pixels_mut() {
                p.0.swap(0, 2);
            }
            Some(Arc::new(RenderImage::new([image::Frame::new(picture)])))
        });
        let wake = self.wake.clone();
        cx.spawn(async move |_, _| {
            if let Some(read) = read.await {
                let _ = picture.set(read);
                let _ = wake.try_send(());
            }
        })
        .detach();
    }

    /// Takes in what the engine says and passes it on; whether the meter
    /// still falls.
    fn hear(
        &mut self,
        sample: &PlaybackTick,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) -> bool {
        let status = &sample.status;
        let frame = status.frame.as_ref();
        let doc = v.published.as_ref().map(|p| p.snapshot.doc_id);
        let ours = frame.filter(|f| Some(f.stamp.doc_id) == doc);
        if ours.is_some_and(|f| f.gpu_ok && f.completion_host_seconds.is_some()) {
            v.pro_media.first_frame_ready();
        }
        let studio = (
            status.studio_render,
            status.refine_progress,
            status.export_estimate.clone(),
            status.effective_quality.to_bits(),
        );
        if self.told.studio.as_ref() != Some(&studio) {
            self.told.studio = Some(studio);
            v.update_builtins(cx);
        }
        v.tell_presented(frame);
        v.settle_gizmos();
        v.watch_still(frame, cx);
        // The front window's restored project is on screen: the other
        // restored windows open theirs now.
        if ours.is_some() {
            v.release_front();
        }
        if !status.layer_failures.is_empty() {
            let contributions = v
                .extensions
                .host
                .as_ref()
                .and_then(|host| host.contributions());
            record_layer_failures(
                &mut v.errors.borrow_mut(),
                &status.layer_failures,
                |failure| {
                    layer_failure_source(failure, v.published.as_deref(), contributions.as_deref())
                },
            );
        }
        self.say(status, v, cx);
        let seconds = |ticks: Ticks| ticks.get() as f64 / TICKS_PER_SECOND as f64;
        v.tick_builtins_at(
            sample.playing,
            status.clock.map_or(0., |clock| seconds(clock.media_time)),
            cx,
        );
        self.clock = status.clock;
        self.wants_display = status.wants_display;
        self.playing = false;
        if let Some(clock) = status.clock {
            let playing = v.watch_run(&clock, sample);
            v.flush_change_cards(cx);
            // Shuttling is a run too: the live timecode shows at every speed.
            self.playing = status.wants_display && clock.state != TransportState::Stopped;
            v.sync_easing_skim(&mut self.told.easing_skim, self.playing || playing, cx);
            self.tell_time(&clock, playing, v, cx);
        }
        let peaks = status.levels.as_ref().map(|l| {
            let peak = &l.master.peak;
            std::array::from_fn(|i| f64::from(peak.get(i).or(peak.first()).copied().unwrap_or(0.)))
        });
        self.say_unheard(status.audio_without_device, peaks, v, cx);
        let Some(timeline) = v.builtins.timeline.clone() else {
            return false;
        };
        self.meter.step(
            peaks,
            self.playing,
            timeline.read(cx).audio_meter_reset_gen(),
        )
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

    /// One readable line of what is wrong; a longer report goes to the error
    /// log.
    fn say(
        &mut self,
        status: &pm_engine_service::ViewerStatus,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) {
        let error = status.error.as_ref().map(|e| {
            let (first, rest) = e.split_once('\n').unwrap_or((e, ""));
            if rest.trim().is_empty() {
                return format!("Viewer: {first}");
            }
            crate::error_log::shared(cx).borrow_mut().push("Viewer", e);
            format!("Viewer: {first} Details are in Window ▸ Error Log.")
        });
        let prepares = pm_engine_service::preparing::is_long();
        let line = error
            .or_else(|| prepares.then(|| "Preparing 3D…".into()))
            .or_else(|| self.told.notice.line(status))
            // The same for each 3D layer: said at once, not layer by layer.
            .or_else(|| status.refused_3d().map(|why| format!("{why}.")))
            .or_else(|| failures_line(status, v.published.as_deref()))
            .or_else(|| status.notice());
        if line == self.told.line {
            return;
        }
        // Layers newly left out (or back): Properties marks them.
        v.update_builtins(cx);
        match &line {
            Some(text) => {
                v.message = text.clone();
                cx.notify();
            }
            None if self.told.line.as_ref() == Some(&v.message) => {
                v.message.clear();
                cx.notify();
            }
            None => {}
        }
        self.told.line = line;
    }

    /// Extensions hear of the transport, and caches go once it rests.
    fn tell_time(
        &mut self,
        clock: &ClockSample,
        playing: bool,
        v: &mut Controller,
        cx: &mut Context<Controller>,
    ) {
        let ticks = clock.media_time.get();
        let seconds = ticks as f64 / TICKS_PER_SECOND as f64;
        let told = &mut self.told;
        let turned = told.playing.replace(playing) != Some(playing);
        if told.activity.replace(ticks) != Some(ticks) || playing || turned {
            let now = told.activity_gen.fetch_add(1, Ordering::AcqRel) + 1;
            if !playing {
                rest_when_idle(told.activity_gen.clone(), now, cx);
            }
        }
        let Some(runtime) = &v.builtins.runtime else {
            return;
        };
        if turned {
            runtime.emit_event(
                "playback",
                &serde_json::json!({
                    "playing": playing,
                    "time": seconds,
                    "rate": clock.rate.num as f64 / clock.rate.den.max(1) as f64,
                }),
            );
        }
        // The playhead (`events.on("time")`): about thirty times a second
        // while it moves, and wherever it lands when stopped, so a panel never
        // polls for it.
        let due = told.time.is_none_or(|(at, when)| {
            (seconds - at).abs() > 1e-6 && (!playing || when.elapsed() >= Duration::from_millis(33))
        });
        if due {
            told.time = Some((seconds, Instant::now()));
            runtime.emit_event(
                "time",
                &serde_json::json!({ "time": seconds, "playing": playing }),
            );
        }
    }

    /// Takes the engine's newest picture, with the outline that belongs to
    /// it; whether one waits for what the panels draw with it.
    fn pick(&mut self, viewer: &Viewer, v: &Controller, window: &Window) -> bool {
        let context = gpui_wgpu::WgpuContextHandle::from_window(window);
        let Some(new) = context.and_then(|context| viewer.screen_picture(context.device())) else {
            return false;
        };
        if self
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
        (self.picture, self.waits) = (Some((new, Instant::now())), None);
        false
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
        let asked = v
            .builtins
            .scrubbing
            .then_some(v.builtins.scrub_time)
            .flatten();
        let clock = scrub_shown(clock, playing, asked);
        let ticks = clock.media_time_at(shown_at(&clock, seen, playing)).get();
        let picture = self
            .picture
            .as_ref()
            .filter(|_| playing)
            .map(|(p, since)| (p.time.get(), since.elapsed()));
        let ticks = over_picture(ticks, picture, v.rate);
        let seconds = ticks as f64 / TICKS_PER_SECOND as f64;
        let format = pm_time::timecode::TimecodeFormat::for_rate(v.rate);
        let easing = v.builtins.timeline.clone().and_then(|t| {
            let covered = meter_covered(v, &t, cx);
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
            code: format.format(v.rate.frame_of(ticks)).to_string(),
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
        let Some(viewer) = &self.viewer else { return };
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
        if self.output != Some(output) {
            self.output = Some(output);
            v.main_output.set(Some(output));
            let _ = viewer.configure(output);
        }
        let canvas = canvas_of(&place, scale);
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
                if let Some((picture, _)) = &self.picture {
                    let o = &picture.output;
                    let pixels = size(DevicePixels(o.width as i32), DevicePixels(o.height as i32));
                    window.paint_texture(part_of(canvas, o), picture.texture.clone(), pixels);
                }
                if let Some(poster) = self.placeholder.as_ref().filter(|_| self.placeholder_shows)
                    && let Some(poster) = poster.picture.get()
                {
                    let pixels = poster.size(0).map(|side| i32::from(side) as f32);
                    let fits = (f32::from(canvas.size.width) / pixels.width)
                        .min(f32::from(canvas.size.height) / pixels.height);
                    let at =
                        Bounds::centered_at(canvas.center(), pixels.map(|side| px(side * fits)));
                    let square = Corners::default();
                    let _ = window.paint_image(at, at, square, 0., poster.clone(), 0, false);
                }
                v.gizmo_lock.paint(canvas, window);
            },
        );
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
        let timeline = v.builtins.timeline.clone();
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
            && let Some(at) = views.get("timeline").and_then(|view| {
                view.read(cx)
                    .timeline_timecode_bounds(px(r.x + r.w), px(slot.w))
            })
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

/// Whether one of the timeline head's controls is where the meter goes.
fn meter_covered(
    v: &Controller,
    timeline: &Entity<crate::timeline_surface::TimelineSurface>,
    cx: &gpui::App,
) -> bool {
    let place = v
        .builtins
        .timeline_place
        .zip(timeline.read(cx).audio_meter_place());
    place.is_some_and(|((r, y), place)| {
        let area = Bounds::new(
            point(px(r.x + place.x as f32), px(r.y + y + place.y as f32)),
            size(px(place.width as f32), px(place.height as f32)),
        );
        let head = v.builtins.views.get("timeline");
        head.is_some_and(|view| view.read(cx).head_control_over(area))
    })
}
/// Gives memory back once nothing has moved for three seconds.
fn rest_when_idle(generation: Arc<AtomicU64>, expected: u64, cx: &mut Context<Controller>) {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(Duration::from_secs(3)).await;
        if generation.load(Ordering::Acquire) != expected {
            return;
        }
        let _ = this.update(cx, |v, _| {
            if v.playing() {
                return;
            }
            if let Some(runtime) = &v.builtins.runtime {
                runtime.memory_pressure();
            }
            if let Some(host) = &v.extensions.host {
                host.memory_pressure();
            }
            pm_engine_service::memory::pressure_relief();
        });
    })
    .detach();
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
        viewer: None,
        output: None,
        clock: None,
        playing: false,
        wants_display: false,
        picture: None,
        waits: None,
        placeholder: None,
        placeholder_shows: false,
        shown: None,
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
