//! A native transport feed. This updates CALayers without notifying GPUI.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;
use crate::session::Controller;
use gpui::App;
use pm_protocol::common::{TICKS_PER_SECOND, Ticks};

impl Controller {
    /// Preview the frame under the graph pointer without moving the playhead
    /// or drawing a second timeline skimmer through the popup.
    fn sync_easing_skim(&self, previous: &mut Option<Ticks>, playing: bool, cx: &App) {
        let frame = self.builtins.timeline.as_ref()
            .filter(|_| !playing)
            .and_then(|timeline| timeline.read(cx).easing_hover_time())
            .and_then(|seconds| {
                let at = seconds.clamp(0., self.duration());
                self.rate.frame_start((at * self.rate.to_f64()).round() as i64).ok()
            })
            .and_then(|tick| Ticks::new(tick).ok());
        if frame == *previous {
            return;
        }
        // Leaving the graph can start a normal timeline skim in the same move.
        let target = frame.or_else(|| {
            self.skimming.at.and_then(|s| Ticks::new((s * TICKS_PER_SECOND as f64).round() as i64).ok())
        });
        if let Some(viewer) = &self.viewer
            && viewer.skim(target, crate::skimming::input()).is_ok()
        {
            *previous = frame;
        }
    }
}

#[derive(Default)]
struct ViewerUpdates {
    /// The viewer's last status line shown (an error, or what a frame leaves
    /// out): set when it changes, cleared only while no other message
    /// replaced it.
    line: Option<String>,
    notice: ExtensionNotice,
    studio: Option<(
        Option<pm_engine_service::StudioRender>,
        Option<pm_engine_service::studio::RefineProgress>,
        pm_engine_service::ExportEstimateState,
        u64,
    )>,
}

impl ViewerUpdates {
    fn frame(
        &mut self,
        status: &pm_engine_service::ViewerStatus,
        v: &mut Controller,
        cx: &mut gpui::Context<Controller>,
    ) {
        let next_studio_status = (
            status.studio_render,
            status.refine_progress,
            status.export_estimate.clone(),
            status.effective_quality.to_bits(),
        );
        if self.studio.as_ref() != Some(&next_studio_status) {
            self.studio = Some(next_studio_status);
            v.update_builtins(cx);
        }
        v.tell_presented(status.frame.as_ref());
        #[cfg(target_os = "macos")]
        v.settle_gizmos(status.frame.as_ref());
        #[cfg(not(target_os = "macos"))]
        v.settle_gizmos(None);
        v.watch_still(status.frame.as_ref(), cx);
    }

    fn say(
        &mut self,
        sample: &pm_engine_service::PlaybackTick,
        v: &mut Controller,
        cx: &mut gpui::Context<Controller>,
    ) {
        let status = &sample.status;
        // One readable line; a longer report goes to Window ▸ Error Log.
        let line = status.error.as_ref().map(|e| {
            let (first, rest) = e.split_once('\n').unwrap_or((e, ""));
            if rest.trim().is_empty() {
                format!("Viewer: {first}")
            } else {
                crate::error_log::shared(cx).borrow_mut().push("Viewer", e);
                format!("Viewer: {first} Details are in Window ▸ Error Log.")
            }
        });
        #[cfg(not(target_os = "macos"))]
        let line = {
            let prepares = pm_engine_service::preparing::is_long();
            line.or_else(|| prepares.then(|| "Preparing 3D…".into()))
        };
        let line = line.or_else(|| self.notice.line(status));
        #[cfg(not(target_os = "macos"))]
        let line = line.or_else(|| status.refused_3d().map(|why| format!("{why}.")));
        let line = line
            .or_else(|| failures_line(status, v.published.as_deref()))
            .or_else(|| status.notice());
        if line != self.line {
            // Layers newly left out (or back): Properties marks them.
            v.update_builtins(cx);
            match &line {
                Some(text) => {
                    v.message = text.clone();
                    cx.notify();
                }
                None if self.line.as_ref() == Some(&v.message) => {
                    v.message.clear();
                    cx.notify();
                }
                None => {}
            }
            self.line = line;
        }
        let time = status.clock.map_or(0., |clock| {
            clock.media_time.get() as f64 / pm_protocol::common::TICKS_PER_SECOND as f64
        });
        v.tick_builtins_at(sample.playing, time, cx);
    }
}

fn report_layer_failures(status: &pm_engine_service::ViewerStatus, v: &Controller) {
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
}

/// Whether one of the timeline head's controls is where the meter goes.
fn meter_covered(
    v: &Controller,
    t: &gpui::Entity<crate::timeline_surface::TimelineSurface>,
    geometry: Option<(pm_shell::layout::Rect, f32)>,
    cx: &App,
) -> bool {
    geometry.zip(t.read(cx).audio_meter_place()).is_some_and(|((r, y), place)| {
        let area = gpui::Bounds::new(
            gpui::point(gpui::px(r.x + place.x as f32), gpui::px(r.y + y + place.y as f32)),
            gpui::size(gpui::px(place.width as f32), gpui::px(place.height as f32)),
        );
        v.builtins.views.get("timeline").is_some_and(|view| view.read(cx).head_control_over(area))
    })
}

fn meter_peaks(status: &pm_engine_service::ViewerStatus) -> Option<[f64; 2]> {
    status.levels.as_ref().map(|l| {
        std::array::from_fn(|i| {
            l.master.peak.get(i).or(l.master.peak.first()).copied().unwrap_or(0.) as f64
        })
    })
}

/// Gives memory back once nothing has moved for three seconds.
fn rest_when_idle(
    gen_ref: std::sync::Arc<std::sync::atomic::AtomicU64>,
    expected: u64,
    cx: &mut gpui::Context<Controller>,
) {
    use gpui::AppContext as _;
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(3))
            .await;
        if gen_ref.load(std::sync::atomic::Ordering::Acquire) != expected {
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

fn playback_event(v: &Controller, clock: &pm_protocol::clock::ClockSample, playing_now: bool) {
    if let Some(runtime) = &v.builtins.runtime {
        let seconds = clock.media_time.get() as f64
            / pm_protocol::common::TICKS_PER_SECOND as f64;
        runtime.emit_event(
            "playback",
            &serde_json::json!({
                "playing": playing_now,
                "time": seconds,
                "rate": clock.rate.num as f64 / clock.rate.den.max(1) as f64,
            }),
        );
    }
}

fn time_event(
    v: &Controller,
    clock: &pm_protocol::clock::ClockSample,
    playing_now: bool,
    film: bool,
    last_time_event: &mut Option<(f64, std::time::Instant)>,
) {
    // The playhead for extensions (`events.on("time")`): about
    // thirty times a second while it moves, and wherever it
    // lands when stopped, so a panel never polls for it.
    let seconds = clock.media_time.get() as f64
        / pm_protocol::common::TICKS_PER_SECOND as f64;
    let due = match *last_time_event {
        None => true,
        Some((at, when)) => {
            (seconds - at).abs() > 1e-6
                && (!playing_now || when.elapsed() >= std::time::Duration::from_millis(33))
        }
    };
    if due && !film && let Some(runtime) = &v.builtins.runtime {
        *last_time_event = Some((seconds, std::time::Instant::now()));
        runtime.emit_event("time", &serde_json::json!({ "time": seconds, "playing": playing_now }));
    }
}

/// When panels hear about the transport: every paused time change, and only
/// the start and end of playback (S3: no GPUI repaint while playing).
#[derive(Default)]
pub struct PanelClock {
    time: f64,
    playing: bool,
}
impl PanelClock {
    pub fn due(&mut self, time: f64, playing: bool) -> bool {
        let due = playing != self.playing || (!playing && time != self.time);
        self.time = time;
        self.playing = playing;
        due
    }
}

/// The clock the head and timecode show: paused during a ruler scrub, the
/// time the scrub last asked for (`asked`, seconds), not yet the viewer's.
pub fn scrub_shown(
    mut clock: pm_protocol::clock::ClockSample,
    playing: bool,
    asked: Option<f64>,
) -> pm_protocol::clock::ClockSample {
    if !playing
        && let Some(seconds) = asked.filter(|s| s.is_finite() && *s >= 0.)
        && let Ok(ticks) = pm_protocol::common::Ticks::new(
            (seconds * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i64,
        )
    {
        clock.media_time = ticks;
    }
    clock
}

/// The host instant a playing playhead and timecode stand for: the next
/// vsync (`vsync`, CADisplayLink host seconds, the same clock as
/// `HostMicros`), never before the sample's own `host_time`. Paused, the
/// sample's time.
pub fn shown_at(
    clock: &pm_protocol::clock::ClockSample,
    vsync: Option<f64>,
    playing: bool,
) -> pm_protocol::common::HostMicros {
    match vsync {
        Some(target) if playing && target.is_finite() && target > 0. => {
            pm_protocol::common::HostMicros::new((target * 1e6) as u64)
                .map_or(clock.host_time, |t| t.max(clock.host_time))
        }
        _ => clock.host_time,
    }
}

pub struct Slot {
    pub w: f32,
    pub h: f32,
}
/// The viewer's header readout stands in for the timeline's head while
/// playing: none while a timeline shows the time, and none over the picture
/// when an extension hides the viewer's header (`panelHeader.modify`).
pub(crate) fn viewer_readout_shown(placed: bool, header_hidden: bool, playing: bool, timeline: bool) -> bool {
    placed && !header_hidden && playing && !timeline
}
/// The native timecode layer's box: exactly the width of `00:00:00:00` in the
/// timecode font (tabular digits, so every time fits), the slot the timeline's
/// readout keeps for it, never over the frame rate beside it.
pub fn timecode_slot(t: &pm_design::Tokens) -> Slot {
    styled_timecode_slot(t, t.typography.timecode, 500.)
}
/// Whether a viewer bound again keeps the placeholder it has: one for the
/// same document, when no new poster was staged for it.
fn placeholder_kept(shown: Option<u64>, staged: bool, doc: Option<u64>) -> bool {
    !staged && shown.is_some() && shown == doc
}
/// The status line for layers a frame leaves out, by name, pointing at
/// where the reason is (Properties shows each layer's own, in words).
fn failures_line(
    status: &pm_engine_service::ViewerStatus,
    published: Option<&pm_kernel::Published>,
) -> Option<String> {
    let first = &status.layer_failures.first()?.layer;
    let ids: std::collections::BTreeSet<_> =
        status.layer_failures.iter().map(|f| &f.layer).collect();
    let name = published
        .and_then(|p| {
            let root = p.snapshot.root()?;
            let at = pm_kernel::model::find_layer(root, first)?;
            let layer = pm_kernel::model::layer_at(root, &at)?;
            layer.get("name").and_then(crate::node_string)
        })
        .filter(|n| !n.is_empty());
    Some(match (ids.len(), name) {
        (1, Some(name)) => format!("“{name}” isn’t drawn. Select it to see why in Properties."),
        (1, None) => "1 layer isn’t drawn. Select it to see why in Properties.".into(),
        (n, Some(name)) => format!(
            "“{name}” and {} more aren’t drawn. Select one to see why in Properties.",
            n - 1
        ),
        (n, None) => format!("{n} layers aren’t drawn. Select one to see why in Properties."),
    })
}

#[cfg(test)]
mod shown_at_tests {
    use super::{scrub_shown, shown_at};
    use pm_protocol::clock::{ClockSample, TransportState};
    use pm_protocol::common::{HostMicros, TICKS_PER_SECOND};

    fn sample(state: TransportState, host_us: u64, media_s: i64) -> ClockSample {
        ClockSample {
            seq: pm_protocol::common::Seq::new(1).unwrap(),
            epoch: 1,
            state,
            host_time: HostMicros::new(host_us).unwrap(),
            media_time: pm_protocol::common::Ticks::new(media_s * TICKS_PER_SECOND).unwrap(),
            rate: pm_protocol::common::PlaybackRate::NORMAL,
            output_latency_us: 0,
            sample_rate: 48_000,
            loop_range: None,
        }
    }

    #[test]
    fn a_playing_head_shows_the_time_at_the_next_vsync() {
        // A sample from 1.000 s, drawn for the vsync at 1.050 s: 50 ms on.
        let c = sample(TransportState::Playing, 1_000_000, 10);
        let at = shown_at(&c, Some(1.05), true);
        assert_eq!(at.get(), 1_050_000);
        let media = c.media_time_at(at).get();
        assert_eq!(media, 10 * TICKS_PER_SECOND + TICKS_PER_SECOND / 20);
    }

    #[test]
    fn never_before_the_sample_and_paused_stays_put() {
        // Pre-roll: the sample is anchored ahead of the vsync. Use its own time.
        let c = sample(TransportState::Playing, 2_000_000, 3);
        assert_eq!(shown_at(&c, Some(1.9), true), c.host_time);
        let paused = sample(TransportState::Stopped, 1_000_000, 3);
        assert_eq!(shown_at(&paused, Some(5.0), false), paused.host_time);
        assert_eq!(shown_at(&c, None, true), c.host_time);
    }

    /// PM-310: scrubbing, the head shows the time the pointer asked for
    /// while the viewer's clock still has the last picture's; playing, or
    /// with no scrub, the clock's own.
    #[test]
    fn a_scrub_shows_the_asked_time_before_the_viewer_lands() {
        let paused = sample(TransportState::Stopped, 1_000_000, 3);
        let shown = scrub_shown(paused, false, Some(4.5));
        assert_eq!(
            shown.media_time_at(shown.host_time).get(),
            9 * TICKS_PER_SECOND / 2
        );
        assert_eq!(scrub_shown(paused, false, None), paused);
        let playing = sample(TransportState::Playing, 1_000_000, 3);
        assert_eq!(scrub_shown(playing, true, Some(4.5)), playing);
    }
}

/// Per-layer compilation failures are not viewer-wide errors: record them
/// before Properties points the person at the Error Log.
fn record_layer_failures(
    log: &mut crate::error_log::Log,
    failures: &[pm_render::LayerFailure],
    source: impl Fn(&pm_render::LayerFailure) -> String,
) {
    for failure in failures {
        let source = source(failure);
        if !log
            .entries
            .iter()
            .any(|entry| entry.source == source && entry.message == failure.message)
        {
            log.push(&source, &failure.message);
        }
    }
}
fn definition_failure_source(
    layer: &str,
    definition: &str,
    contributions: Option<&serde_json::Value>,
) -> String {
    let owner = contributions
        .and_then(|value| value["layers"].as_array())
        .and_then(|layers| layers.iter().find(|item| item["id"] == definition))
        .and_then(|item| item["owner"].as_str())
        .unwrap_or(definition);
    format!("Extension {owner} ({definition}), layer {layer}")
}
fn layer_failure_source(
    failure: &pm_render::LayerFailure,
    published: Option<&pm_kernel::Published>,
    contributions: Option<&serde_json::Value>,
) -> String {
    let layer = published.and_then(|p| {
        let root = p.snapshot.root()?;
        let comp = pm_kernel::model::comp_node(root, Some(&failure.composition)).unwrap_or(root);
        let at = pm_kernel::model::find_layer(comp, &failure.layer)?;
        pm_kernel::model::layer_at(comp, &at)
    });
    match layer
        .and_then(|layer| layer.get("d"))
        .and_then(|data| data.get("definition"))
        .and_then(crate::node_string)
    {
        Some(definition) => definition_failure_source(&failure.layer, definition, contributions),
        None => format!("Layer {}", failure.layer),
    }
}
#[cfg(test)]
mod extension_compile_log_tests {
    use super::{definition_failure_source, record_layer_failures};
    #[test]
    fn failed_extension_layers_log_the_owner_and_full_compiler_message_once() {
        let contributions =
            serde_json::json!({"layers":[{"id":"macos.cursor","owner":"macos-cursor"}]});
        let source = definition_failure_source("cursor-1", "macos.cursor", Some(&contributions));
        assert!(source.contains("macos-cursor"));
        let failures = vec![pm_render::LayerFailure {
            composition: "main".into(),
            layer: "cursor-1".into(),
            message: "shader compile failed\nline 33: cannot compare bool and float".into(),
        }];
        let mut log = crate::error_log::Log::default();
        for _ in 0..3 {
            record_layer_failures(&mut log, &failures, |_| source.clone());
        }
        assert_eq!(log.entries.len(), 1);
        assert_eq!(log.entries[0].message, failures[0].message);
        assert_eq!(log.entries[0].source, source);
    }
}

#[cfg(test)]
mod placeholder_tests {
    /// A viewer bound again before the project's first frame (its document
    /// published again while it settles) keeps the stand-in picture; another
    /// document, or a poster staged for a new open, replaces it (PM-384).
    #[test]
    fn a_viewer_bound_again_keeps_its_placeholder() {
        assert!(super::placeholder_kept(Some(7), false, Some(7)));
        assert!(!super::placeholder_kept(Some(7), true, Some(7)), "a new open's poster");
        assert!(!super::placeholder_kept(Some(7), false, Some(8)), "another document");
        assert!(!super::placeholder_kept(None, false, Some(7)), "none shown");
    }

}

#[cfg(test)]
#[path = "../cursor_render_tests.rs"]
mod cursor_render_tests;

/// Give the latest switch precedence over earlier bypassed effects.
#[derive(Default)]
struct ExtensionNotice {
    previous: Option<Vec<String>>,
    newest: Option<String>,
}

impl ExtensionNotice {
    fn line(&mut self, status: &pm_engine_service::ViewerStatus) -> Option<String> {
        let disabled = || status.unavailable.iter().filter(|ext| ext.why == "is turned off");
        if self.previous.as_ref().is_none_or(|previous| {
            !disabled().map(|ext| ext.id.as_str()).eq(previous.iter().map(String::as_str))
        }) {
            self.newest = self.previous.as_ref().and_then(|previous| {
                disabled().find(|ext| !previous.contains(&ext.id)).map(|ext| ext.id.clone())
            });
            self.previous = Some(disabled().map(|ext| ext.id.clone()).collect());
        }
        let id = self.newest.as_deref()?;
        let owner = disabled().find(|ext| ext.id == id)?;
        let line = format!("{} {}", owner.name, owner.why);
        let Some(missing) = status.missing_effects.iter().find(|missing| {
            missing.revision.is_none() && owner.would_provide(&missing.effect)
        }) else {
            return Some(line);
        };
        let layers = if missing.layers == 1 { "layer" } else { "layers" };
        Some(format!(
            "{line}: {} is bypassed on {} {layers}",
            missing.effect, missing.layers
        ))
    }
}

#[cfg(test)]
mod extension_notice_tests {
    use super::ExtensionNotice;
    use pm_engine_service::{ViewerStatus, resources::Unavailable};

    fn turned_off(id: &str, name: &str) -> Unavailable {
        Unavailable {
            id: id.into(),
            name: name.into(),
            why: "is turned off".into(),
            provides: vec![format!("{id}.effect")],
        }
    }

    #[test]
    fn words_status_names_the_extension_that_just_turned_off() {
        let mut status = ViewerStatus {
            missing_effects: ["old.effect", "tint.effect"].into_iter().map(|effect| {
                pm_render::effects::versions::MissingEffect {
                    effect: effect.into(), revision: None, layers: 1,
                }
            }).collect(),
            unavailable: vec![turned_off("old", "Earlier Effects")],
            ..ViewerStatus::default()
        };
        let mut notice = ExtensionNotice::default();
        assert!(notice.line(&status).is_none());
        assert!(status.notice().unwrap().starts_with("Earlier Effects is turned off"));
        status.unavailable.push(turned_off("tint", "Acceptance Tint"));
        let expected = Some("Acceptance Tint is turned off: tint.effect is bypassed on 1 layer");
        assert_eq!(notice.line(&status).as_deref(), expected);
        assert_eq!(notice.line(&status).as_deref(), expected);
        status.missing_effects.pop();
        assert_eq!(notice.line(&status).as_deref(), Some("Acceptance Tint is turned off"));
        status.unavailable.pop();
        assert!(notice.line(&status).is_none());
    }
}

#[cfg(test)]
mod viewer_readout_tests {
    use pm_shell::view::{panel_header_hidden, PanelHeaderMod};
    /// An extension hides the viewer's header during playback with the
    /// timeline closed: the readout does not draw over the picture, and
    /// comes back when the header is shown again.
    #[test]
    fn an_extension_hidden_viewer_header_hides_the_playing_readout() {
        let patch = |hidden| PanelHeaderMod {
            panel_id: "viewer".into(),
            hidden: Some(hidden),
            ..Default::default()
        };
        let mut mods = vec![patch(true)];
        let shown = |mods: &[PanelHeaderMod]| {
            super::viewer_readout_shown(true, panel_header_hidden(mods, "viewer"), true, false)
        };
        assert!(!shown(&mods));
        // A later title-only patch leaves it hidden.
        mods.push(PanelHeaderMod {
            panel_id: "viewer".into(),
            title: Some("Picture".into()),
            ..Default::default()
        });
        assert!(!shown(&mods));
        mods.push(patch(false));
        assert!(shown(&mods));
        assert!(shown(&[]));
        // Another panel's hide is not the viewer's.
        assert!(shown(&[PanelHeaderMod { panel_id: "timeline".into(), hidden: Some(true), ..Default::default() }]));
        // A timeline on screen keeps the time: the viewer shows none.
        assert!(!super::viewer_readout_shown(true, false, true, true));
    }
}
