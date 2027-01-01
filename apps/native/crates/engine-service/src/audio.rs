//! A viewer's audio playback (plan sections 15 and 16; contract 6): the
//! master clock of the presenter.
//!
//! One control thread per viewer owns a `pm_audio::playback::Playback` (the
//! output device through `cpal`) and its own mirror of the document, fed
//! with the same updates the render thread gets. The render thread never
//! blocks on audio: it sends controls and reads the clock through a
//! [`ClockHandle`]. The device opens at the first Play, or earlier once
//! warmed ([`AudioCtl::Warm`]): while paused, when the composition has
//! something to hear and no control arrived for [`WARM_IDLE`] (today's
//! `requestContextWarmup` opens its AudioContext on idle the same way), so
//! the first Play does not wait for the device to open. A new revision
//! reaches the mixer at most every [`PROJECT_INTERVAL`] while edits stream
//! in (pm-audio glides from what played into the new mix). A gain gesture
//! auditions its commands on a disposable mix and bypasses that throttle.
//!
//! When no output device opens, [`AudioLink::failed`] says so and the
//! presenter runs its line on the host clock instead. On Linux a lost or
//! missing PCM leaves the playback running silently on that clock so the
//! same project and transport are ready when the output returns.
//!
//! J/K/L, play around, and audio scrub (section 15) go to pm-audio's
//! transport; the mixer's monitor solo follows the renderer's mixer panel,
//! and the levels of what is heard go back to it about 30 times a second
//! while playing ([`LEVELS_INTERVAL`]).

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pm_audio::playback::{ClockHandle, CommandReceipt, Playback, PlaybackConfig, Start};
use pm_audio::{MixFormat, SourceCache};
use pm_protocol::clock::{AudioLevels, SeekMode, TransportCommand, TransportState};
use pm_protocol::common::{PlaybackRate, TickRange, Ticks};
use serde::Serialize;

use crate::media::MediaMap;

/// The shortest interval between two mixes of new revisions.
pub const PROJECT_INTERVAL: Duration = Duration::from_millis(30);

/// Shorter render-ahead for interactive faders. The ring still grows with
/// callback size to maintain its device-specific refill reserve.
#[cfg(feature = "kernel")]
const INTERACTIVE_AHEAD_MS: u32 = 24;

/// Levels go to the renderer this often while playing (the mixer panel
/// draws at the display rate and steps its own ballistics in between).
pub const LEVELS_INTERVAL: Duration = Duration::from_millis(33);

/// How long a prepared Play waits for the render thread to
/// time its start ([`AudioCtl::StartAt`], normally within milliseconds)
/// before it starts on its own.
const HELD_START_MAX_US: u64 = 150_000;

/// Bound queued transport answers when a producer stalls behind an earlier command.
const MAX_PENDING_COMMANDS: usize = 64;

/// Where the levels of what is heard go (the renderer's port).
pub type LevelsSink = Box<dyn Fn(AudioLevels) + Send>;

/// Opens a viewer's playback: the default output device in the app, a
/// headless device side in tests.
type DeviceOpener = Box<
    dyn FnMut(MixFormat, Arc<SourceCache>, PlaybackConfig) -> pm_audio::Result<Playback> + Send,
>;

fn default_device_opener() -> DeviceOpener {
    Box::new(Playback::start)
}
/// How long the controls must rest before a warmed thread checks whether
/// the composition is audible and opens the device.
pub const WARM_IDLE: Duration = Duration::from_millis(100);

/// `1`: play into a simulated output device instead of the system's (a
/// machine whose audio output does not run, measurements of the audio
/// clock's start and A/V sync): 48 kHz stereo, 512-frame buffers called
/// back one buffer ahead of their output, and [`SIM_LATENCY_US`] to the
/// speaker.
pub const SIM_AUDIO_ENV: &str = "POWERMOVE_ENGINE_SIM_AUDIO";
pub const SIM_LATENCY_US: u32 = 10_000;
/// Diagnostic latency of the simulated device only. Physical devices keep
/// their reported latency; no system audio setting is changed.
pub const SIM_LATENCY_ENV: &str = "POWERMOVE_ENGINE_SIM_LATENCY_US";

fn simulation_latency(value: Option<&str>) -> u32 {
    value
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| *v <= 1_000_000)
        .unwrap_or(SIM_LATENCY_US)
}

/// A simulated output device on its own thread ([`SIM_AUDIO_ENV`]).
struct SimDevice {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<()>>,
    latency_us: u32,
}

impl SimDevice {
    const RATE: u32 = 48_000;
    const BUFFER: usize = 512;

    fn start(mut side: pm_audio::playback::DeviceSide, latency_us: u32) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("pm-sim-audio".into())
            .spawn(move || {
                use pm_audio::clock::host_now_us;
                let buffer_us = Self::BUFFER as u64 * 1_000_000 / u64::from(Self::RATE);
                let first = host_now_us() + 2 * buffer_us;
                let mut out = vec![0f32; Self::BUFFER * 2];
                let mut frames = 0u64;
                while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                    // The buffer's first frame reaches the output here; the
                    // device asks for it a buffer before.
                    let at = first + frames * 1_000_000 / u64::from(Self::RATE);
                    let call = at.saturating_sub(buffer_us);
                    let now = host_now_us();
                    if call > now {
                        std::thread::sleep(Duration::from_micros(call - now));
                    }
                    side.callback(&mut out, 2, at);
                    frames += Self::BUFFER as u64;
                }
            })
            .ok();
        Self {
            stop,
            thread,
            latency_us,
        }
    }
}

impl Drop for SimDevice {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Decoded audio kept per viewer.
const SOURCE_BUDGET: usize = 16 * 1024 * 1024;
const DECODE_WORKERS: usize = 2;

// The audio control thread is ordinary-priority. Keep these clock reads and
// the diagnostic write out of pm-audio's real-time producer and callback.
fn play_receive_stamp(ctl: &AudioCtl) -> Option<u64> {
    (pm_audio::profile::enabled()
        && matches!(
            ctl,
            AudioCtl::Play { .. } | AudioCtl::Transport(TransportCommand::Play { .. })
        ))
    .then(pm_audio::clock::host_now_us)
}

#[derive(Clone, Copy, Default)]
struct ProjectTiming {
    start_us: u64,
    clone_done_us: u64,
    build_send_done_us: u64,
    status_done_us: u64,
}

/// Disposable mixer edits. A gesture holds its last sample until the audio
/// mirror catches up to the committed revision, so release never dips back.
#[cfg(feature = "kernel")]
#[derive(Debug, Clone)]
pub enum GainPreview {
    Sample {
        gesture: u64,
        /// Relative key moves are valid only against their starting revision.
        base_revision: Option<u64>,
        commands: Vec<pm_kernel::Command>,
    },
    Finish {
        gesture: u64,
        revision: Option<u64>,
    },
}

#[cfg(feature = "kernel")]
impl GainPreview {
    pub fn gesture() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(feature = "kernel")]
struct ActiveGain {
    gesture: u64,
    base_revision: Option<u64>,
    commands: Vec<pm_kernel::Command>,
    commit: Option<u64>,
}

#[cfg(feature = "kernel")]
impl ActiveGain {
    fn preview_document(&self, doc: &pm_model::Document) -> Option<Arc<pm_model::Document>> {
        if self
            .base_revision
            .is_some_and(|base| base != doc.revision())
        {
            return None;
        }
        let mut preview = doc.clone();
        for command in &self.commands {
            let ops = command
                .plan(preview.root()?, pm_kernel::Origin::Interface)
                .ok()?;
            preview.apply_ops(&ops).ok()?;
        }
        Some(Arc::new(preview))
    }
}

pub enum AudioCtl {
    #[cfg(feature = "kernel")]
    GainPreview(GainPreview),
    Document {
        root: Option<pm_model::Node>,
        revision: pm_protocol::common::Revision,
    },
    MemoryPressure,
    /// A transport command for the audio thread. A Play is prepared and
    /// held for its [`AudioCtl::StartAt`].
    Transport(TransportCommand),
    /// When the held Play `play` presents its first sample: host µs `at`
    /// (0: as soon as it is queued), the line the picture starts on. A later
    /// Play makes it stale: ignored.
    StartAt {
        play: u64,
        at: i64,
    },
    Media(MediaMap),
    Composition(String),
    /// Seek to `from` (ticks) and play at `rate`, the first frame heard at
    /// host µs `at` (the line the picture starts on too).
    Play {
        from: i64,
        rate: PlaybackRate,
        at: i64,
    },
    Pause,
    /// Open the device ahead of the first Play once the composition is
    /// audible and the controls rest.
    Warm,
    /// A seek while playing.
    Seek(i64),
    /// A scrub seek while paused: a grain at `ticks` when audio scrub is on.
    Scrub(i64),
    /// Play around `at` (ticks): from `pre` before to `post` after, then
    /// back to `at`.
    PlayAround {
        at: i64,
        pre: Ticks,
        post: Ticks,
    },
    AudioScrub(bool),
    /// The skimmer is at `at` (ticks), moving at `rate` (a J/K/L rate); its
    /// grains are `grain_ms` long. `None`: the pointer left the timeline.
    Skim {
        at: Option<i64>,
        rate: PlaybackRate,
        grain_ms: u64,
    },
    /// Audio skimming on or off.
    SkimAudio(bool),
    /// The mixer panel's monitor solo (strip ids; `None`: every strip).
    Solo(Option<HashSet<String>>),
    SetLoop(Option<TickRange>),
    Shutdown,
}

/// Skim audio (FCP's audio skimming): grains at the skimmer, back to back.
#[derive(Debug)]
struct SkimGrains {
    on: bool,
    /// Where the skimmer is and how it moves.
    target: Option<(i64, PlaybackRate)>,
    /// The last grain: where, and when it started.
    last: Option<(i64, Instant)>,
    grain: Duration,
}
impl Default for SkimGrains {
    fn default() -> Self {
        Self {
            on: false,
            target: None,
            last: None,
            grain: Duration::from_millis(pm_audio::transport::GRAIN_MIN_MS as u64),
        }
    }
}
impl SkimGrains {
    /// The grain to start now, if the skimmer moved since the last one and
    /// that one has played out.
    fn due(&self, now: Instant) -> Option<(i64, PlaybackRate)> {
        let (at, rate) = self.target.filter(|_| self.on)?;
        match self.last {
            Some((last, _)) if last == at => None,
            Some((_, started)) if now < started + self.grain => None,
            _ => Some((at, rate)),
        }
    }
    /// When the next grain could start (the skimmer moved during a grain).
    fn next_due(&self) -> Option<Instant> {
        let (at, _) = self.target.filter(|_| self.on)?;
        match self.last {
            Some((last, started)) if last != at => Some(started + self.grain),
            _ => None,
        }
    }
    fn started(&mut self, at: i64, now: Instant) {
        self.last = Some((at, now));
    }
    /// The skimmer's position is dropped: nothing is due until it moves.
    fn decline(&mut self) {
        self.target = None;
    }
}

/// What the audio thread reports (the engine's status).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStatus {
    /// Presenter ingress, before document, surface, and DSP preparation work.
    pub ingress_request_us: Option<u64>,
    pub device: Option<String>,
    pub device_rate: Option<u32>,
    pub latency_us: Option<u32>,
    pub error: Option<String>,
    pub projects: u64,
    pub underruns: u64,
    /// Output device cycles that overran their real-time deadline.
    pub device_overloads: u64,
    pub device_callbacks: u64,
    pub starved_renders: u64,
    pub problems: Vec<String>,
    pub start_timing: Option<pm_audio::playback::StartTiming>,
    pub prepared_starts: Vec<i64>,
}

pub struct AudioLink {
    tx: Sender<AudioCtl>,
    clock: Arc<Mutex<Option<ClockHandle>>>,
    status: Arc<Mutex<AudioStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioLink {
    /// Starts the control thread with the view's document and media;
    /// `levels` receives the levels of what is heard while playing.
    pub fn start(
        doc: pm_model::Document,
        composition: String,
        media: MediaMap,
        levels: LevelsSink,
    ) -> Result<AudioLink, String> {
        let (tx, rx) = channel();
        let clock = Arc::new(Mutex::new(None));
        let status = Arc::new(Mutex::new(AudioStatus::default()));
        let (thread_clock, thread_status) = (clock.clone(), status.clone());
        let thread = crate::qos::spawn_engine_thread(
            pm_protocol::error::EngineProcess::Interactive,
            "pm-viewer-audio",
            move || {
                Control {
                    rx,
                    clock: thread_clock,
                    status: thread_status,
                    doc: Arc::new(doc),
                    composition,
                    media,
                    playback: None,
                    sim: None,
                    plays: 0,
                    pending_commands: VecDeque::new(),
                    dirty: true,
                    broken: false,
                    loop_range: None,
                    last_project: None,
                    audio_scrub: false,
                    skim: SkimGrains::default(),
                    solo: None,
                    levels,
                    last_levels: None,
                    levels_running: false,
                    watch_until: None,
                    warm: false,
                    warm_due: None,
                    paused_at: 0,
                    transport_running: false,
                    #[cfg(feature = "kernel")]
                    gain: None,
                    open_device: default_device_opener(),
                }
                .run()
            },
        )
        .map_err(|e| format!("could not start the audio thread: {e}"))?;
        Ok(AudioLink {
            tx,
            clock,
            status,
            thread: Some(thread),
        })
    }

    #[cfg(feature = "kernel")]
    pub(crate) fn preview_sender(&self) -> Sender<AudioCtl> {
        self.tx.clone()
    }

    pub fn send(&self, ctl: AudioCtl) {
        if matches!(&ctl, AudioCtl::Play { .. } | AudioCtl::PlayAround { .. }) {
            self.status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ingress_request_us = Some(pm_audio::clock::host_now_us());
        }
        let sent_us = (pm_audio::profile::enabled() && matches!(&ctl, AudioCtl::Play { .. }))
            .then(pm_audio::clock::host_now_us);
        let _ = self.tx.send(ctl);
        if let Some(sent_us) = sent_us {
            eprintln!("pm-audio-node-send sent_us={sent_us}");
        }
    }

    /// The device clock, once the device opened.
    pub fn clock(&self) -> Option<ClockHandle> {
        self.clock.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// No output device could be opened.
    pub fn failed(&self) -> bool {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .is_some()
    }

    /// What plays goes to no output device.
    pub fn without_device(&self) -> bool {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .device
            .is_none()
    }

    pub fn status(&self) -> AudioStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for AudioLink {
    fn drop(&mut self) {
        let _ = self.tx.send(AudioCtl::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct PendingCommand {
    receipt: CommandReceipt,
    pause: bool,
}

struct Control {
    rx: Receiver<AudioCtl>,
    clock: Arc<Mutex<Option<ClockHandle>>>,
    status: Arc<Mutex<AudioStatus>>,
    /// Shared with the mixer after a project goes out; unshared (copied)
    /// while the controls rest, so neither an edit nor a Play waits for the
    /// copy ([`Control::unshare_document`]).
    doc: Arc<pm_model::Document>,
    composition: String,
    media: MediaMap,
    playback: Option<Playback>,
    /// The simulated device driving `playback` ([`SIM_AUDIO_ENV`]).
    sim: Option<SimDevice>,
    /// Plays received: the newest is
    /// the one a held start belongs to.
    plays: u64,
    /// Individually answered Pause, SetLoop, and exact Seek commands. Their
    /// FIFO application is guaranteed by the producer queue even across
    /// separate control-thread receive batches.
    pending_commands: VecDeque<PendingCommand>,
    /// The mixer plays an older revision, media map, or composition.
    dirty: bool,
    /// An update did not apply; wait for a resync.
    broken: bool,
    loop_range: Option<TickRange>,
    last_project: Option<Instant>,
    audio_scrub: bool,
    skim: SkimGrains,
    solo: Option<HashSet<String>>,
    levels: LevelsSink,
    last_levels: Option<Instant>,
    /// Levels went out while playing; one silent message follows the stop.
    levels_running: bool,
    /// After a play, a scrub, or a play around, the device starts within the
    /// pre-roll and the output latency: watch for its levels until then.
    watch_until: Option<Instant>,
    /// Asked to open the device ahead of Play ([`AudioCtl::Warm`]).
    warm: bool,
    /// When to check, once the controls rested ([`WARM_IDLE`]).
    warm_due: Option<Instant>,
    /// Latest paused playhead, including seeks before the device opens.
    paused_at: i64,
    transport_running: bool,
    open_device: DeviceOpener,
    #[cfg(feature = "kernel")]
    gain: Option<ActiveGain>,
}

impl Control {
    fn run(mut self) {
        let requested = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
        let pending = requested.clone();
        let memory = crate::memory::Registration::new(2, move |share, _| {
            pending.store(share, std::sync::atomic::Ordering::Release);
        });
        let mut had_playback = false;
        let mut idle_since: Option<Instant> = None;
        let mut idle_trimmed = false;
        const IDLE_TRIM: Duration = Duration::from_secs(2);
        const DEVICE_IDLE_PAUSE: Duration = Duration::from_secs(30);
        loop {
            let share = requested.swap(u64::MAX, std::sync::atomic::Ordering::AcqRel);
            if share != u64::MAX || (!had_playback && self.playback.is_some()) {
                if let Some(playback) = &self.playback {
                    playback.set_cache_budget((memory.grant() as usize).min(SOURCE_BUDGET));
                }
                self.apply(AudioCtl::MemoryPressure, None);
                if crate::memory::pressure() == crate::memory::Pressure::Critical {
                    crate::memory::pressure_relief();
                }
            }
            had_playback = self.playback.is_some();
            memory.report(pm_protocol::lease::LeaseCategories {
                other: crate::memory::bytes(
                    self.playback.as_ref().map_or(0, |p| p.cache_bytes() as u64),
                ),
                ..Default::default()
            });
            // Paused silence gives back decoded audio first, then pauses the
            // CoreAudio HAL stream so it stops firing 750 Hz real-time
            // callbacks while the editor is idle. The device takes a moment to
            // start again, so it keeps running through ordinary editing.
            let audio_idle = self.playback.is_some()
                && !self.running()
                && !self.levels_running
                && self.skim.next_due().is_none()
                && self.pending_commands.is_empty()
                && !self.dirty
                && self.watch_until.is_none_or(|w| Instant::now() >= w);
            let idle_pause_wait = if audio_idle {
                let since = *idle_since.get_or_insert_with(Instant::now);
                let elapsed = since.elapsed();
                if elapsed >= IDLE_TRIM
                    && !idle_trimmed
                    && let Some(playback) = &self.playback
                {
                    playback.release_idle_cache();
                    crate::memory::pressure_relief();
                    idle_trimmed = true;
                }
                if elapsed >= DEVICE_IDLE_PAUSE {
                    if let Some(playback) = &self.playback {
                        playback.pause_device();
                    }
                    None
                } else if elapsed < IDLE_TRIM {
                    Some(IDLE_TRIM - elapsed)
                } else {
                    Some(DEVICE_IDLE_PAUSE - elapsed)
                }
            } else {
                idle_since = None;
                idle_trimmed = false;
                None
            };
            let max_idle = if self.playback.is_some() {
                Duration::from_secs(2)
            } else {
                Duration::from_secs(5)
            };
            let timeout = self.wait().min(max_idle);
            let timeout = idle_pause_wait.map_or(timeout, |w| timeout.min(w));
            let first = match self.rx.recv_timeout(timeout) {
                Ok(ctl) => Some(ctl),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let mut controls: Vec<(AudioCtl, Option<u64>)> = first
                .into_iter()
                .map(|ctl| {
                    let received_us = play_receive_stamp(&ctl);
                    (ctl, received_us)
                })
                .collect();
            while let Ok(ctl) = self.rx.try_recv() {
                let received_us = play_receive_stamp(&ctl);
                controls.push((ctl, received_us));
            }
            let rested = controls.is_empty();
            let starting = controls.iter().any(|(c, _)| {
                matches!(
                    c,
                    AudioCtl::Play { .. }
                        | AudioCtl::PlayAround { .. }
                        | AudioCtl::Transport(
                            TransportCommand::Play { .. } | TransportCommand::PlayAround { .. }
                        )
                )
            });
            let _priority = starting.then(pm_audio::playback::StartPriority::new);
            let mut controls = controls.into_iter().peekable();
            while let Some((ctl, received_us)) = controls.next() {
                #[cfg(feature = "kernel")]
                if matches!(&ctl, AudioCtl::GainPreview(GainPreview::Sample { .. }))
                    && matches!(
                        controls.peek(),
                        Some((AudioCtl::GainPreview(GainPreview::Sample { .. }), _))
                    )
                {
                    continue;
                }
                if !self.apply(ctl, received_us) {
                    self.shutdown();
                    return;
                }
            }
            self.drain_pending_commands();
            self.skim_grain();
            if self.playback.is_none() && self.warm {
                if !rested || self.warm_due.is_none() {
                    // A control came: check once they rest again.
                    self.warm_due = Some(Instant::now() + WARM_IDLE);
                } else if self.warm_due.is_some_and(|due| Instant::now() >= due) {
                    self.warm_due = None;
                    self.warm_if_audible();
                }
            }
            let due = self
                .last_project
                .is_none_or(|last| last.elapsed() >= PROJECT_INTERVAL);
            if self.playback.is_some() && self.dirty && due {
                let _ = self.set_project();
            }
            self.send_levels();
            self.report();
            if rested || !starting {
                self.unshare_document();
            }
        }
        self.shutdown();
    }

    /// Copies the document the mixer shares, between controls, so the next
    /// edit applies in place: a long project's copy takes milliseconds,
    /// which an edit and the Play right after it would otherwise wait for.
    fn unshare_document(&mut self) {
        if Arc::strong_count(&self.doc) > 1 {
            Arc::make_mut(&mut self.doc);
        }
    }

    /// How long the control thread may sleep before it has work: the next
    /// project push, warm-up check, levels message or skim grain.
    fn wait(&self) -> Duration {
        // Feed warmed devices while paused too: their mixers decode and
        // pre-roll at the playhead before the first Play arrives.
        let feeding = self.playback.is_some();
        let timeout = match (feeding, self.dirty, self.last_project) {
            (true, true, Some(last)) => PROJECT_INTERVAL.saturating_sub(last.elapsed()),
            (true, true, None) => Duration::ZERO,
            _ if self.playback.is_none() && self.warm_due.is_some() => {
                self.warm_due.map_or(Duration::ZERO, |due| {
                    due.saturating_duration_since(Instant::now())
                })
            }
            // Paused and settled: wake calmly for diagnostics instead of
            // polling at 30 Hz forever while nothing is playing.
            _ if feeding => Duration::from_secs(2),
            _ => Duration::from_secs(3600),
        };
        // Levels while the device plays (or is about to).
        let watching = self.watch_until.is_some_and(|w| Instant::now() < w);
        let timeout = if self.running() || self.levels_running || watching {
            timeout.min(self.last_levels.map_or(Duration::ZERO, |l| {
                LEVELS_INTERVAL.saturating_sub(l.elapsed())
            }))
        } else {
            timeout
        };
        // A moved skimmer waits for the grain playing to end.
        self.skim.next_due().map_or(timeout, |due| {
            timeout.min(due.saturating_duration_since(Instant::now()))
        })
    }

    /// Starts the next skim grain once the one playing ends, at the latest
    /// skimmer position: grains follow the pointer back to back, each faded
    /// in and out (no clicks), and none starts while the pointer rests.
    fn skim_grain(&mut self) {
        let Some((at, rate)) = self.skim.due(Instant::now()) else {
            return;
        };
        if self.transport_running || (self.playback.is_none() && !self.open()) {
            // Playing (or no device): no grain, and no deadline left behind
            // that would keep the control thread from sleeping.
            self.skim.decline();
            return;
        }
        if self.dirty {
            let _ = self.set_project();
        }
        self.skim.started(at, Instant::now());
        self.command(TransportCommand::Grain {
            time: Ticks::new(at.max(0)).unwrap_or(Ticks::ZERO),
            rate,
        });
    }

    /// Whether the device plays a run (or a grain).
    fn running(&self) -> bool {
        self.playback
            .as_ref()
            .and_then(|p| p.clock())
            .is_some_and(|c| c.state != TransportState::Stopped)
    }

    /// The levels of what is heard, at most every [`LEVELS_INTERVAL`]; once
    /// silent after a run stops.
    fn send_levels(&mut self) {
        let Some(playback) = &self.playback else {
            return;
        };
        if self
            .last_levels
            .is_some_and(|l| l.elapsed() < LEVELS_INTERVAL)
        {
            return;
        }
        let running = self.running();
        // A queued Pause has not necessarily reached the producer yet. Do
        // not publish another running meter frame while its ACK is pending.
        if running && self.pending_commands.iter().any(|pending| pending.pause) {
            return;
        }
        if !running && !self.levels_running {
            return;
        }
        let Some(meters) = playback.meters() else {
            return;
        };
        let meters = if running { meters } else { meters.silent() };
        pm_audio::meter::hear(&meters);
        (self.levels)(meters.to_levels(playback.format().sample_rate));
        self.last_levels = Some(Instant::now());
        self.levels_running = running;
    }

    fn shutdown(&mut self) {
        *self.clock.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.sim = None;
        if let Some(mut playback) = self.playback.take() {
            playback.shutdown();
        }
        // Shutdown is queued after the receipts, so every earlier command has
        // either answered or its sender disconnected by the time the join ends.
        self.drain_pending_commands();
    }

    /// Returns false on shutdown.
    fn apply(&mut self, ctl: AudioCtl, received_us: Option<u64>) -> bool {
        match ctl {
            #[cfg(feature = "kernel")]
            AudioCtl::GainPreview(update) => {
                match update {
                    GainPreview::Sample {
                        gesture,
                        base_revision,
                        commands,
                    } => {
                        if self.gain.as_ref().is_some_and(|g| {
                            g.gesture == gesture
                                && g.base_revision == base_revision
                                && g.commands == commands
                        }) {
                            return true;
                        }
                        self.gain = Some(ActiveGain {
                            gesture,
                            base_revision,
                            commands,
                            commit: None,
                        });
                    }
                    GainPreview::Finish { gesture, revision } => {
                        let Some(gain) = self.gain.as_mut().filter(|g| g.gesture == gesture) else {
                            return true;
                        };
                        gain.commit = revision;
                        if revision.is_some_and(|r| self.doc.revision() < r) {
                            return true;
                        }
                        self.gain = None;
                    }
                }
                // Separate from the document throttling. Nothing goes to the
                // frame renderer and no transport command is sent.
                self.apply_gain_preview();
            }
            AudioCtl::Transport(command) => {
                // Counted before anything can fail, as the ingress numbers them.
                if matches!(command, TransportCommand::Play { .. }) {
                    self.plays += 1;
                }
                match command {
                    TransportCommand::Play { .. } | TransportCommand::PlayAround { .. } => {
                        let opening = self.playback.is_none();
                        if opening && !self.open() {
                            return true;
                        }
                        if self.dirty {
                            let _ = self.set_project();
                        }
                        // Seek/pause/loop controls have already reached the
                        // producer through this same FIFO. Play its own current
                        // playhead rather than a delayed render-thread estimate.
                        // A playback this Play opened starts at 0 and never got
                        // the seeks before it (they only moved `paused_at`
                        // while no device was open): seek it to the playhead
                        // first, as the other opening paths do.
                        self.transport_running = true;
                        let set_loop = TransportCommand::SetLoop {
                            range: self.loop_range,
                        };
                        // The render thread times the Play's start (picture
                        // and sound on one line); a play-around starts at once,
                        // and so does a Play whose device is only now starting:
                        // the picture follows it.
                        let starting = self.start_device() || opening;
                        let start = if matches!(command, TransportCommand::Play { .. })
                            && !starting
                        {
                            Start::Held(pm_audio::clock::host_now_us() + HELD_START_MAX_US)
                        } else {
                            Start::Ready
                        };
                        if opening {
                            self.commands(
                                &[
                                    set_loop,
                                    TransportCommand::Seek {
                                        time: Ticks::new(self.paused_at).unwrap_or(Ticks::ZERO),
                                        mode: SeekMode::Exact,
                                    },
                                    command,
                                ],
                                start,
                            );
                        } else {
                            self.commands(&[set_loop, command], start);
                        }
                    }
                    TransportCommand::Seek {
                        time,
                        mode: SeekMode::Scrub,
                    } => {
                        let seek = if self.transport_running {
                            AudioCtl::Seek(time.get())
                        } else {
                            AudioCtl::Scrub(time.get())
                        };
                        return self.apply(seek, received_us);
                    }
                    TransportCommand::Pause => return self.apply(AudioCtl::Pause, received_us),
                    TransportCommand::Seek { time, .. } => {
                        return self.apply(AudioCtl::Seek(time.get()), received_us);
                    }
                    TransportCommand::SetLoop { range } => {
                        return self.apply(AudioCtl::SetLoop(range), received_us);
                    }
                    TransportCommand::AudioScrub { enabled } => {
                        return self.apply(AudioCtl::AudioScrub(enabled), received_us);
                    }
                    _ => self.enqueue_simple_command(command),
                }
            }
            AudioCtl::StartAt { play, at } => {
                // A stale start (a newer Play was forwarded since) would
                // time that Play's held start on another line.
                if play == self.plays
                    && let Some(playback) = &self.playback
                {
                    playback.time_held_start(at.max(0) as u64);
                }
            }
            AudioCtl::Shutdown => return false,
            AudioCtl::MemoryPressure => {
                if let Some(playback) = &self.playback {
                    playback.memory_pressure();
                }
            }
            AudioCtl::Document { root, revision } => {
                // A viewer only ever resyncs the whole document (a Replace),
                // which cannot fail; the thread's mirror is rebuilt from it.
                *Arc::make_mut(&mut self.doc) = pm_model::Document::from_root(root, revision.get());
                self.broken = false;
                self.dirty = true;
            }
            AudioCtl::Media(media) => {
                self.media = media;
                self.dirty = true;
            }
            AudioCtl::Composition(composition) => {
                if composition != self.composition {
                    self.composition = composition;
                    self.dirty = true;
                }
            }
            AudioCtl::SetLoop(range) => {
                self.loop_range = range;
                self.enqueue_simple_command(TransportCommand::SetLoop { range });
            }
            AudioCtl::Pause => {
                self.transport_running = false;
                self.enqueue_simple_command(TransportCommand::Pause);
            }
            AudioCtl::Warm => self.warm = true,
            AudioCtl::Seek(at) => {
                self.paused_at = at.max(0);
                self.enqueue_simple_command(TransportCommand::Seek {
                    time: Ticks::new(self.paused_at).unwrap_or(Ticks::ZERO),
                    mode: SeekMode::Exact,
                });
            }
            AudioCtl::Scrub(at) => {
                self.paused_at = at.max(0);
                if !self.audio_scrub {
                    // Paused timeline moves must still reach the warm mixer.
                    // This is an ordinary exact seek, so preserve FIFO without
                    // waiting for its ACK before the following Play is sent.
                    self.enqueue_simple_command(TransportCommand::Seek {
                        time: Ticks::new(at.max(0)).unwrap_or(Ticks::ZERO),
                        mode: SeekMode::Exact,
                    });
                    return true;
                }
                if self.playback.is_none() && !self.open() {
                    return true;
                }
                if self.dirty {
                    let _ = self.set_project();
                }
                self.command(TransportCommand::Seek {
                    time: Ticks::new(at.max(0)).unwrap_or(Ticks::ZERO),
                    mode: SeekMode::Scrub,
                });
            }
            AudioCtl::PlayAround { at, pre, post } => {
                self.transport_running = true;
                if self.playback.is_none() && !self.open() {
                    return true;
                }
                if self.dirty {
                    let _ = self.set_project();
                }
                self.command(TransportCommand::Seek {
                    time: Ticks::new(at.max(0)).unwrap_or(Ticks::ZERO),
                    mode: SeekMode::Exact,
                });
                self.command(TransportCommand::PlayAround {
                    pre_roll: pre,
                    post_roll: post,
                });
            }
            AudioCtl::Skim { at, rate, grain_ms } => {
                self.skim.target = at.map(|at| (at, rate));
                self.skim.grain = Duration::from_millis(grain_ms);
            }
            AudioCtl::SkimAudio(on) => {
                self.skim.on = on;
                if !on {
                    self.skim.target = None;
                }
            }
            AudioCtl::AudioScrub(enabled) => {
                self.audio_scrub = enabled;
                self.command(TransportCommand::AudioScrub { enabled });
            }
            AudioCtl::Solo(solo) => {
                self.solo = solo.clone();
                if let Some(playback) = &self.playback {
                    playback.set_monitor_solo(solo);
                }
            }
            AudioCtl::Play { from, rate, at } => {
                self.transport_running = true;
                let profiled = received_us.is_some();
                let begin_us = profiled.then(pm_audio::clock::host_now_us).unwrap_or(0);
                let opening = self.playback.is_none();
                if self.playback.is_none() && !self.open() {
                    return true;
                }
                let starting = self.start_device() || opening;
                let open_done_us = profiled.then(pm_audio::clock::host_now_us).unwrap_or(0);
                self.paused_at = from.max(0);
                let dirty = self.dirty;
                let project = dirty.then(|| self.set_project()).flatten();
                let dispatch_us = profiled.then(pm_audio::clock::host_now_us).unwrap_or(0);
                self.commands(
                    &[
                        TransportCommand::SetLoop {
                            range: self.loop_range,
                        },
                        TransportCommand::Seek {
                            time: Ticks::new(from.max(0)).unwrap_or(Ticks::ZERO),
                            mode: SeekMode::Exact,
                        },
                        TransportCommand::Play { rate },
                    ],
                    // A device that is only now starting would pass over the
                    // audio before its first buffer. It starts with that
                    // buffer instead, and the picture follows it.
                    if at > 0 && !starting {
                        Start::At(at as u64)
                    } else {
                        Start::Ready
                    },
                );
                if let Some(received_us) = received_us {
                    let ack_us = pm_audio::clock::host_now_us();
                    let project = project.unwrap_or_default();
                    eprintln!(
                        "pm-audio-node-play received_us={received_us} begin_us={begin_us} open_done_us={open_done_us} project_start_us={} clone_done_us={} build_send_done_us={} status_done_us={} dispatch_us={dispatch_us} ack_us={ack_us} dirty={dirty} opened={opening}",
                        project.start_us,
                        project.clone_done_us,
                        project.build_send_done_us,
                        project.status_done_us,
                    );
                }
            }
        }
        true
    }

    /// Opens the device when the composition has something to hear (the mixer
    /// gets the project at Play). Until it does, the next control checks
    /// again.
    fn warm_if_audible(&mut self) {
        if self.playback.is_some() || self.broken || self.doc.root().is_none() {
            return;
        }
        let mut ev = pm_eval::Evaluator::new();
        if pm_audio::graph::audible(&self.doc, &self.composition, &mut ev).unwrap_or(false)
            && self.open()
        {
            let _ = self.set_project();
            self.command(TransportCommand::SetLoop {
                range: self.loop_range,
            });
            self.command(TransportCommand::Seek {
                time: Ticks::new(self.paused_at).unwrap_or(Ticks::ZERO),
                mode: SeekMode::Exact,
            });
        }
    }

    fn command(&mut self, command: TransportCommand) {
        self.commands(&[command], Start::Ready);
    }

    fn enqueue_simple_command(&mut self, command: TransportCommand) {
        let Some(playback) = &self.playback else {
            return;
        };
        let pause = matches!(command, TransportCommand::Pause);
        if self.pending_commands.len() == MAX_PENDING_COMMANDS {
            let result = self
                .pending_commands
                .pop_front()
                .expect("bounded receipts")
                .receipt
                .wait();
            self.record_transport_result(result);
        }
        match playback.enqueue_command(command) {
            Ok(receipt) => self
                .pending_commands
                .push_back(PendingCommand { receipt, pause }),
            Err(error) => {
                self.drain_pending_commands();
                self.record_transport_result(Err(error));
            }
        }
        self.drain_pending_commands();
    }

    fn drain_pending_commands(&mut self) {
        while let Some(result) = self
            .pending_commands
            .front()
            .and_then(|pending| pending.receipt.try_result())
        {
            self.pending_commands.pop_front();
            self.record_transport_result(result);
        }
    }

    fn record_transport_result(&self, result: pm_audio::Result<()>) {
        if let Err(error) = result {
            let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
            let problem = format!("transport: {error}");
            if !status.problems.contains(&problem) {
                status.problems.push(problem);
                if status.problems.len() > 16 {
                    status.problems.remove(0);
                }
            }
        }
    }

    /// Commands in order; a Play among them presents its first sample at
    /// `start`.
    fn commands(&mut self, commands: &[TransportCommand], start: Start) {
        let Some(playback) = &self.playback else {
            return;
        };
        if commands.iter().any(|command| {
            matches!(
                command,
                TransportCommand::Play { .. }
                    | TransportCommand::PlayAround { .. }
                    | TransportCommand::Grain { .. }
                    | TransportCommand::Seek {
                        mode: SeekMode::Scrub,
                        ..
                    }
            )
        }) {
            self.watch_until = Some(Instant::now() + Duration::from_millis(1500));
        }
        let result = playback.commands_at(commands.iter().copied(), start);
        // This ACK is a FIFO barrier for all earlier queued simple controls;
        // report their individual failures before this command's failure.
        self.drain_pending_commands();
        self.record_transport_result(result);
    }

    /// Starts an output device that rested through a long pause. Whether it
    /// was resting: its first buffer is then still to come.
    fn start_device(&self) -> bool {
        self.playback.as_ref().is_some_and(|p| p.resume_device())
    }

    /// Opens the output device. False (and a reported error) when none opens.
    fn open(&mut self) -> bool {
        #[cfg(feature = "kernel")]
        let config = PlaybackConfig {
            ahead_ms: INTERACTIVE_AHEAD_MS,
            ..PlaybackConfig::default()
        };
        #[cfg(not(feature = "kernel"))]
        let config = PlaybackConfig::default();
        let rate = pm_audio::mixer::project_sample_rate(&self.doc);
        let cache = SourceCache::new(SOURCE_BUDGET, DECODE_WORKERS);
        let started = if std::env::var(SIM_AUDIO_ENV).as_deref() == Ok("1") {
            let latency_us = simulation_latency(std::env::var(SIM_LATENCY_ENV).ok().as_deref());
            Playback::start_headless(
                MixFormat::stereo(rate),
                cache,
                config.clone(),
                SimDevice::RATE,
                2,
                latency_us,
            )
            .map(|(playback, side)| {
                self.sim = Some(SimDevice::start(side, latency_us));
                playback
            })
        } else {
            (self.open_device)(MixFormat::stereo(rate), cache, config)
        };
        match started {
            Ok(playback) => {
                playback.set_standard_evaluator(|| {
                    pm_eval::Evaluator::new()
                        .with_expressions(Arc::new(pm_render::expr::PmExprEngine))
                });
                let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
                status.device = playback
                    .device()
                    .map(|d| d.name.clone())
                    .or(self.sim.as_ref().map(|_| "simulated".into()));
                status.device_rate = Some(playback.device_rate());
                status.latency_us = playback
                    .device()
                    .map(|d| d.latency_us())
                    .or(self.sim.as_ref().map(|sim| sim.latency_us));
                status.error = None;
                drop(status);
                *self.clock.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(playback.clock_handle());
                playback.set_monitor_solo(self.solo.clone());
                let _ = playback.command(TransportCommand::AudioScrub {
                    enabled: self.audio_scrub,
                });
                self.playback = Some(playback);
                self.dirty = true;
                true
            }
            Err(error) => {
                self.status.lock().unwrap_or_else(|e| e.into_inner()).error =
                    Some(format!("no audio output: {error}"));
                false
            }
        }
    }

    #[cfg(feature = "kernel")]
    fn gain_document(&self) -> Option<Arc<pm_model::Document>> {
        self.gain.as_ref()?.preview_document(&self.doc)
    }

    #[cfg(feature = "kernel")]
    fn apply_gain_preview(&self) {
        if let Some(playback) = &self.playback {
            let doc = self.gain_document().unwrap_or_else(|| self.doc.clone());
            let _ = playback.preview_levels(doc, &self.composition, &self.media);
        }
    }

    fn set_project(&mut self) -> Option<ProjectTiming> {
        let Some(playback) = &self.playback else {
            return None;
        };
        let profiled = pm_audio::profile::enabled();
        let mut timing = ProjectTiming {
            start_us: profiled.then(pm_audio::clock::host_now_us).unwrap_or(0),
            ..ProjectTiming::default()
        };
        self.last_project = Some(Instant::now());
        if self.broken || self.doc.root().is_none() {
            return profiled.then_some(timing);
        }
        self.dirty = false;
        #[cfg(feature = "kernel")]
        if self
            .gain
            .as_ref()
            .and_then(|g| g.commit)
            .is_some_and(|r| self.doc.revision() >= r)
        {
            self.gain = None;
        }
        #[cfg(feature = "kernel")]
        let doc = self.gain_document().unwrap_or_else(|| self.doc.clone());
        #[cfg(not(feature = "kernel"))]
        let doc = self.doc.clone();
        timing.clone_done_us = profiled.then(pm_audio::clock::host_now_us).unwrap_or(0);
        let result = playback.set_project(doc, &self.composition, &self.media);
        timing.build_send_done_us = profiled.then(pm_audio::clock::host_now_us).unwrap_or(0);
        match result {
            Ok(problems) => {
                let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
                status.projects += 1;
                for (asset, path, message) in problems {
                    status.problems.push(format!(
                        "{asset} ({}): {message}",
                        PathBuf::from(path).display()
                    ));
                }
                let excess = status.problems.len().saturating_sub(16);
                status.problems.drain(..excess);
            }
            Err(error) => {
                let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
                status.problems.push(format!("mix: {error}"));
                let excess = status.problems.len().saturating_sub(16);
                status.problems.drain(..excess);
            }
        }
        timing.status_done_us = profiled.then(pm_audio::clock::host_now_us).unwrap_or(0);
        profiled.then_some(timing)
    }

    fn report(&self) {
        if let Some(playback) = &self.playback {
            report_playback(&self.status, playback);
        }
    }
}

/// Copies a playback's counters and new render errors into the status
/// (every [`LEVELS_INTERVAL`]). A message already listed is not listed
/// again, so a recurring error never pushes the others out of the 16.
fn report_playback(status: &Mutex<AudioStatus>, playback: &Playback) {
    let stats = playback.stats();
    let errors = playback.take_errors();
    let mut status = status.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(target_os = "linux")]
    if status.device.as_deref() != Some("simulated") {
        let device = playback.device();
        if status.device.as_deref() != device.map(|d| d.name.as_str()) {
            status.device = device.map(|d| d.name.clone());
        }
        status.device_rate = device.map(|_| playback.device_rate());
        status.latency_us = device.map(|d| d.latency_us());
    }
    status.underruns = stats.underruns;
    status.device_overloads = stats.device_overloads;
    status.device_callbacks = stats.device_callbacks;
    status.starved_renders = stats.starved_renders;
    status.start_timing = playback.start_timing();
    status.prepared_starts = playback.prepared_starts();
    for error in errors {
        if !status.problems.contains(&error) {
            status.problems.push(error);
        }
    }
    let excess = status.problems.len().saturating_sub(16);
    status.problems.drain(..excess);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use pm_audio::offline::{PcmFormat, WavWriter};
    use pm_model::json::parse;

    use super::*;

    #[test]
    fn simulated_output_latency_defaults_and_stays_bounded() {
        assert_eq!(simulation_latency(None), SIM_LATENCY_US);
        assert_eq!(simulation_latency(Some("160000")), 160_000);
        assert_eq!(simulation_latency(Some("0")), 0);
        for value in ["-1", "garbage", "1000001", "4294967296"] {
            assert_eq!(simulation_latency(Some(value)), SIM_LATENCY_US);
        }
    }

    fn write_wav(path: &Path, rate: u32, planar: &[Vec<f32>]) {
        let frames = planar[0].len();
        let inter: Vec<f32> = (0..frames)
            .flat_map(|i| planar.iter().map(move |c| c[i]))
            .collect();
        let file = std::fs::File::create(path).unwrap();
        let mut w = WavWriter::new(
            std::io::BufWriter::new(file),
            PcmFormat::F32,
            planar.len() as u16,
            rate,
        )
        .unwrap();
        w.write(0, &inter).unwrap();
        w.finish().unwrap();
    }

    fn clip(id: &str, asset: &str) -> String {
        format!(
            r#"{{"id":"{id}","type":"audio","name":"{id}","from":0,"dur":1,"on":true,"solo":false,"group":null,"parent":null,"p":{{}},"fx":[],"masks":[],"d":{{"asset":"{asset}","gain":1,"trim":0,"fadeIn":0,"fadeOut":0}}}}"#
        )
    }

    /// Run with a monitored ALSA default output. Each strip has a distinct
    /// frequency so a recording can also verify the mix at the sink.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "plays three tones on the default output"]
    fn linux_output_plays_three_project_layers() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = std::collections::BTreeMap::new();
        let mut layers = Vec::new();
        for (id, hz) in [("low", 330.), ("mid", 550.), ("high", 770.)] {
            let path = dir.path().join(format!("{id}.wav"));
            let tone: Vec<_> = (0..48_000)
                .map(|i| (std::f32::consts::TAU * hz * i as f32 / 48_000.).sin() * 0.1)
                .collect();
            write_wav(&path, 48_000, &[tone.clone(), tone]);
            paths.insert(id.into(), Some(path));
            layers.push(clip(id, id));
        }
        let project = format!(
            r#"{{"id":"P","compId":"C","w":320,"h":180,"fps":60,"dur":1,"layers":[{}],"comps":{{}},"assets":{{}}}}"#,
            layers.join(",")
        );
        let doc = pm_model::Document::new(Some(parse(&project).unwrap()), 1);
        let (tx, rx) = channel();
        let audio = AudioLink::start(
            doc,
            "C".into(),
            MediaMap(Arc::new(paths)),
            Box::new(move |levels| {
                let _ = tx.send(levels);
            }),
        )
        .unwrap();
        audio.send(AudioCtl::Play {
            from: 0,
            rate: PlaybackRate::NORMAL,
            at: 0,
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let levels = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if levels.media_time.get() > pm_time::TICKS_PER_SECOND / 2 {
                for id in ["low", "mid", "high"] {
                    assert!(
                        levels
                            .strips
                            .iter()
                            .any(|s| s.id == id && s.levels.peak[0] > 0.09)
                    );
                }
                assert!(levels.master.rms[0] > 0.1);
                break;
            }
        }
        let status = audio.status();
        assert!(status.device_callbacks > 0 && status.device.is_some());
        assert!(status.problems.is_empty(), "{:?}", status.problems);
        assert_eq!(status.underruns, 0);
        assert_eq!(
            audio.clock().unwrap().latest().unwrap().state,
            TransportState::Playing
        );
        audio.send(AudioCtl::Pause);
    }

    /// Drive actual playback PCM without opening an output device.
    #[cfg(feature = "kernel")]
    fn gain_capture(
        source: &Path,
        embedded: bool,
        reference: Option<&Path>,
        ahead_ms: u32,
        callback_patience: Duration,
        script: impl Fn(&mut Control, usize),
    ) -> Vec<Vec<f32>> {
        use pm_audio::clock::host_now_us;
        const RATE: u32 = 48_000;
        const BUFFER: usize = 512;
        let mut layers = if embedded {
            format!(
                r#"{{"id":"tone","type":"video","from":0,"dur":4,"on":true,"d":{{"asset":"a","embeddedAudio":true,"audioGain":1}}}}"#
            )
        } else {
            format!(
                r#"{{"id":"tone","type":"audio","from":0,"dur":4,"on":true,"d":{{"asset":"a","gain":1}}}}"#
            )
        };
        let cache = SourceCache::new(24 << 20, 2);
        let blocks = (RATE as usize * 4).div_ceil(pm_audio::source::BLOCK) as u64;
        let mut paths =
            std::collections::BTreeMap::from([("a".to_owned(), Some(source.to_path_buf()))]);
        if let Some(reference) = reference {
            layers.push(',');
            layers.push_str(&clip("reference", "b").replace(r#""dur":1"#, r#""dur":4"#));
            paths.insert("b".into(), Some(reference.to_path_buf()));
            let decoded = cache.open(reference, None).unwrap();
            for block in 0..blocks {
                cache.block(&decoded, block, true).unwrap();
            }
        }
        let project = format!(
            r#"{{"id":"P","compId":"C","w":320,"h":180,"fps":30,"dur":4,"layers":[{layers}],"comps":{{}},"assets":{{}}}}"#,
        );
        let media = MediaMap(Arc::new(paths));
        let decoded = cache.open(source, None).unwrap();
        for block in 0..blocks {
            cache.block(&decoded, block, true).unwrap();
        }
        let (playback, mut side) = Playback::start_headless(
            MixFormat::stereo(RATE),
            cache.clone(),
            PlaybackConfig {
                ahead_ms,
                preroll_ms: 0,
                ..PlaybackConfig::default()
            },
            RATE,
            2,
            0,
        )
        .unwrap();
        let (_tx, rx) = channel();
        let mut control = Control {
            rx,
            clock: Default::default(),
            status: Default::default(),
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    parse(&project).unwrap(),
                )),
                1,
            )),
            composition: "C".into(),
            media,
            playback: Some(playback),
            sim: None,
            plays: 0,
            pending_commands: VecDeque::new(),
            dirty: true,
            broken: false,
            loop_range: None,
            last_project: None,
            audio_scrub: false,
            skim: Default::default(),
            solo: None,
            levels: Box::new(|_| {}),
            last_levels: None,
            levels_running: false,
            watch_until: None,
            warm: false,
            warm_due: None,
            paused_at: 0,
            transport_running: false,
            open_device: default_device_opener(),
            gain: None,
        };
        control.set_project();
        control
            .playback
            .as_ref()
            .unwrap()
            .command(TransportCommand::Play {
                rate: PlaybackRate::NORMAL,
            })
            .unwrap();
        // Clock time advances on the device independently of the test
        // scheduler. Keep each callback a full 512 samples, except the
        // final sample count of the exported fixture.
        let mut out = [0.0; BUFFER * 2];
        let mut capture = vec![Vec::new(), Vec::new()];
        let deadline = Instant::now() + Duration::from_secs(3);
        while side.queued_frames() < BUFFER && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(side.queued_frames() >= BUFFER);
        let host = host_now_us();
        let tick = Duration::from_micros(BUFFER as u64 * 1_000_000 / u64::from(RATE));
        let mut epoch = None;
        for sample in (0..RATE as usize * 2).step_by(BUFFER) {
            let deadline = Instant::now() + callback_patience;
            while side.queued_frames() < BUFFER && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                side.queued_frames() >= BUFFER,
                "dropout at frame {sample}: {:?}, {:?}",
                control.playback.as_ref().unwrap().stats(),
                control.playback.as_ref().unwrap().take_errors()
            );
            script(&mut control, sample);
            let at = host + sample as u64 * 1_000_000 / u64::from(RATE);
            side.callback(&mut out, 2, at);
            let clock = control.playback.as_ref().unwrap().clock().unwrap();
            assert_eq!(clock.state, TransportState::Playing);
            assert_eq!(
                clock.epoch,
                *epoch.get_or_insert(clock.epoch),
                "restarted playback"
            );
            let ticks_per_frame = pm_time::TICKS_PER_SECOND / i64::from(RATE);
            let media = clock
                .media_time_at(pm_protocol::common::HostMicros::new(at).unwrap())
                .get();
            assert!(
                (media - sample as i64 * ticks_per_frame).abs() <= ticks_per_frame,
                "playhead jumped at frame {sample}: {media} ticks"
            );
            let n = BUFFER.min(RATE as usize * 2 - sample);
            for (i, dst) in capture.iter_mut().enumerate() {
                dst.extend(out.chunks_exact(2).take(n).map(|frame| frame[i]));
            }
            // A delayed test thread cannot emulate missed callbacks by
            // issuing them back-to-back and draining the ring.
            std::thread::sleep(tick);
        }
        control.shutdown();
        drop(side);
        cache.shutdown();
        capture
    }

    #[cfg(feature = "kernel")]
    fn gain_sample(control: &mut Control, embedded: bool, value: f64) {
        let path = if embedded { "c.audioGain" } else { "c.gain" };
        let command = pm_kernel::commands::properties::SetProperty::new(
            "tone",
            path,
            pm_model::Value::Number(value),
            0.0,
        );
        control.apply(
            AudioCtl::GainPreview(GainPreview::Sample {
                gesture: 1,
                base_revision: None,
                commands: vec![pm_kernel::PropertyCommand::Set(command).into()],
            }),
            None,
        );
    }

    #[test]
    #[cfg(feature = "kernel")]
    fn live_gain_key_delta_is_applied_once_when_commit_arrives_before_finish() {
        let project = parse(
            r#"{"id":"P","compId":"C","w":320,"h":180,"fps":30,"dur":4,"comps":{},"layers":[
                {"id":"tone","type":"audio","from":0,"dur":4,"on":true,"d":{"gain":{
                    "v":1,"kf":[{"i":"first","t":0,"v":1},{"i":"second","t":2,"v":1}]
                }}}
            ]}"#,
        )
        .unwrap();
        let base =
            pm_model::Document::new(Some(pm_model::canonical::canonical_project(project)), 1);
        let edit = ActiveGain {
            gesture: 1,
            base_revision: Some(base.revision()),
            commands: vec![
                pm_kernel::KeyframeCommand::GraphMove {
                    key_ids: vec!["first".into()],
                    delta: 0.,
                    value_delta: -0.25,
                }
                .into(),
            ],
            commit: None,
        };
        let committed = edit.preview_document(&base).unwrap();
        assert!(committed.revision() > base.revision());
        assert!(edit.preview_document(&committed).is_none());
    }

    #[test]
    #[cfg(feature = "kernel")]
    fn live_gain_changes_playing_audio_smoothly_and_escape_restores_it() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("constant.wav");
        let reference = directory.path().join("reference.wav");
        write_wav(
            &file,
            48_000,
            &[vec![0.5; 48_000 * 4], vec![0.0; 48_000 * 4]],
        );
        write_wav(
            &reference,
            48_000,
            &[vec![0.0; 48_000 * 4], vec![0.2; 48_000 * 4]],
        );
        for embedded in [false, true] {
            let start = 512 * 48;
            let cancel = 512 * 96;
            let capture = gain_capture(
                &file,
                embedded,
                Some(&reference),
                INTERACTIVE_AHEAD_MS,
                Duration::ZERO,
                |control, sample| {
                    match sample {
                        sample if sample == start => gain_sample(control, embedded, 0.25),
                        sample if sample == cancel => {
                            control.apply(
                                AudioCtl::GainPreview(GainPreview::Finish {
                                    gesture: 1,
                                    revision: None,
                                }),
                                None,
                            );
                        }
                        _ => (),
                    }
                    assert_eq!(control.doc.revision(), 1);
                },
            );
            let wave = &capture[0];
            let ramp = &wave[start..start + 2_400];
            let onset = ramp
                .iter()
                .position(|v| *v < 0.4999)
                .expect("audible gain must respond within 50 ms");
            let settled = wave[start + onset..start + 3_000]
                .iter()
                .position(|v| (*v - 0.125).abs() < 1e-4)
                .expect("the ramp must reach the selected gain");
            assert!(
                (480..=672).contains(&settled),
                "ramp lasts {settled} frames"
            );
            eprintln!(
                "embedded={embedded}, onset={:.2} ms, ramp={:.2} ms",
                onset as f64 / 48.,
                settled as f64 / 48.,
            );
            assert!(capture[1][start..].iter().all(|v| (*v - 0.2).abs() < 1e-4));
            assert!(
                ramp.windows(2).all(|v| (v[1] - v[0]).abs() < 0.002),
                "the gain must ramp"
            );
            assert!(
                wave[start + 3_000..cancel]
                    .iter()
                    .all(|&v| (v - 0.125).abs() < 1e-4)
            );
            let back = &wave[cancel..cancel + 2_400];
            assert!(
                back.iter().any(|&v| v > 0.13),
                "Escape must restore the previous mix"
            );
            assert!(back.windows(2).all(|v| (v[1] - v[0]).abs() < 0.002));
            assert!(
                wave[cancel + 3_000..]
                    .iter()
                    .all(|&v| (v - 0.5).abs() < 1e-4)
            );
        }
    }

    #[test]
    #[cfg(feature = "kernel")]
    fn live_gain_records_two_seconds_of_interactive_audio_when_requested() {
        let Some(path) = std::env::var_os("PM_LIVE_GAIN_CAPTURE") else {
            return;
        };
        let path = PathBuf::from(path);
        let source = tempfile::tempdir().unwrap();
        let file = source.path().join("sine.wav");
        let tone: Vec<f32> = (0..192_000)
            .map(|i| (i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() as f32 * 0.5)
            .collect();
        write_wav(&file, 48_000, &[tone.clone(), tone]);
        let capture = gain_capture(
            &file,
            false,
            None,
            INTERACTIVE_AHEAD_MS,
            Duration::from_secs(1),
            |control, sample| {
                let distance = sample.saturating_sub(12_288);
                if (12_288..60_288).contains(&sample) && sample % 1024 == 0 {
                    gain_sample(
                        control,
                        false,
                        10f64.powf(-12.0 * distance as f64 / (20. * 48_000.)),
                    );
                }
                if sample == 60_416 {
                    let gain = 10f64.powf(-12. / 20.);
                    gain_sample(control, false, gain);
                    control.apply(
                        AudioCtl::GainPreview(GainPreview::Finish {
                            gesture: 1,
                            revision: Some(2),
                        }),
                        None,
                    );
                    let mut next = control.doc.as_ref().clone();
                    let loc = pm_kernel::model::find_layer(next.root().unwrap(), "tone").unwrap();
                    let mut path = loc.path();
                    path.extend(["d".into(), "gain".into()]);
                    next.apply_ops(&[pm_model::Op::Leaf(pm_model::Patch::set(
                        path,
                        pm_model::Value::Number(gain),
                    ))])
                    .unwrap();
                    control.apply(
                        AudioCtl::Document {
                            root: next.root().cloned(),
                            revision: pm_protocol::common::Revision::new(2).unwrap(),
                        },
                        None,
                    );
                    control.set_project();
                    assert!(control.gain.is_none());
                }
            },
        );
        write_wav(&path.join("after.wav"), 48_000, &capture);
    }

    #[test]
    fn queued_controls_report_ordered_errors_and_shutdown_drains() {
        struct ShutdownCache(Arc<SourceCache>);
        impl Drop for ShutdownCache {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }

        let cache = SourceCache::new(1 << 20, 0);
        let _decode_workers = ShutdownCache(cache.clone());
        let (playback, _side) = Playback::start_headless(
            MixFormat::stereo(48_000),
            cache,
            PlaybackConfig::default(),
            48_000,
            2,
            0,
        )
        .unwrap();
        let (_tx, rx) = channel();
        let status = Arc::new(Mutex::new(AudioStatus {
            problems: vec!["media: missing".into()],
            ..AudioStatus::default()
        }));
        let mut control = Control {
            rx,
            clock: Arc::new(Mutex::new(None)),
            status: status.clone(),
            doc: Arc::new(pm_model::Document::new(None, 1)),
            composition: "C".into(),
            media: MediaMap::default(),
            playback: Some(playback),
            sim: None,
            plays: 0,
            pending_commands: VecDeque::new(),
            dirty: false,
            broken: false,
            loop_range: None,
            last_project: None,
            audio_scrub: false,
            skim: SkimGrains::default(),
            solo: None,
            levels: Box::new(|_| {}),
            last_levels: None,
            levels_running: false,
            watch_until: None,
            warm: false,
            warm_due: None,
            paused_at: 0,
            transport_running: false,
            #[cfg(feature = "kernel")]
            gain: None,
            open_device: default_device_opener(),
        };
        let invalid_loop = TransportCommand::SetLoop {
            range: Some(TickRange {
                start: Ticks::ZERO,
                end: Ticks::ZERO,
            }),
        };
        control.enqueue_simple_command(invalid_loop);
        // The frontend requests a scrub for a paused timeline move even
        // with audible scrubbing disabled. It must enqueue the exact seek
        // without waiting for its own or the earlier control's receipt.
        assert!(control.apply(AudioCtl::Scrub(Ticks::from_whole_seconds(1).get()), None));
        assert_eq!(control.paused_at, Ticks::from_whole_seconds(1).get());
        control.enqueue_simple_command(invalid_loop);
        control.commands(
            &[TransportCommand::Play {
                rate: PlaybackRate { num: 3, den: 1 },
            }],
            Start::Ready,
        );

        assert!(control.pending_commands.is_empty());
        let problems = status.lock().unwrap().problems.clone();
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert_eq!(problems[0], "media: missing");
        assert!(problems[1].contains("loop range must be non-empty"));
        assert!(problems[2].contains("playback at 3/1"));
        assert_eq!(
            control
                .playback
                .as_ref()
                .unwrap()
                .clock()
                .unwrap()
                .media_time,
            Ticks::from_whole_seconds(1),
        );

        // Shutdown joins the producer before draining even a receipt that
        // was deliberately left in the queue without another control poll.
        status.lock().unwrap().problems.clear();
        let receipt = control
            .playback
            .as_ref()
            .unwrap()
            .enqueue_command(invalid_loop)
            .unwrap();
        control.pending_commands.push_back(PendingCommand {
            receipt,
            pause: false,
        });
        control.shutdown();
        assert!(control.pending_commands.is_empty());
        let problems = status.lock().unwrap().problems.clone();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("loop range must be non-empty"));
    }

    /// A Play or a play around forwarded before the device opened (the
    /// warm-up waits for the controls to rest) plays from the playhead the
    /// seeks before it set, not from the fresh transport's 0: in the
    /// clock the picture follows and in what is heard.
    #[test]
    fn forwarded_play_that_opens_the_device_starts_at_the_playhead() {
        use pm_audio::playback::DeviceSide;

        let rate = 48_000u32;
        let directory = tempfile::Builder::new()
            .prefix("pm-node-audio-open-play-")
            .tempdir()
            .unwrap();
        // Silence for 2 s, then a 0.5 tone: only a start at the playhead
        // hears the tone at once.
        let file = directory.path().join("steps.wav");
        let left: Vec<f32> = (0..rate as usize * 4)
            .map(|i| if i < rate as usize * 2 { 0.0 } else { 0.5 })
            .collect();
        write_wav(&file, rate, &[left, vec![0.0; rate as usize * 4]]);
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":30,"dur":4,"layers":[{}],"comps":{{}},"assets":{{}},"params":{{}}}}"#,
            clip("steps", "a").replace(r#""dur":1"#, r#""dur":4"#),
        );
        let playhead = Ticks::from_whole_seconds(2);
        for start in [
            TransportCommand::Play {
                rate: PlaybackRate::NORMAL,
            },
            TransportCommand::PlayAround {
                pre_roll: Ticks::ZERO,
                post_roll: Ticks::from_whole_seconds(1),
            },
        ] {
            let sides: Arc<Mutex<Vec<DeviceSide>>> = Arc::default();
            let caches: Arc<Mutex<Vec<Arc<SourceCache>>>> = Arc::default();
            let (opened_sides, opened_caches) = (sides.clone(), caches.clone());
            let (_tx, rx) = channel();
            let media = MediaMap(Arc::new(std::collections::BTreeMap::from([(
                "a".to_string(),
                Some(file.clone()),
            )])));
            let mut control = Control {
                rx,
                clock: Arc::new(Mutex::new(None)),
                status: Arc::new(Mutex::new(AudioStatus::default())),
                doc: Arc::new(pm_model::Document::new(Some(parse(&text).unwrap()), 1)),
                composition: "C".into(),
                media,
                playback: None,
                sim: None,
                plays: 0,
                pending_commands: VecDeque::new(),
                dirty: true,
                broken: false,
                loop_range: None,
                last_project: None,
                audio_scrub: false,
                skim: SkimGrains::default(),
                solo: None,
                levels: Box::new(|_| {}),
                last_levels: None,
                levels_running: false,
                watch_until: None,
                warm: true,
                warm_due: None,
                paused_at: 0,
                transport_running: false,
                #[cfg(feature = "kernel")]
                gain: None,
                open_device: Box::new(move |format, cache, config| {
                    opened_caches.lock().unwrap().push(cache.clone());
                    let (playback, side) =
                        Playback::start_headless(format, cache, config, rate, 2, 5_000)?;
                    opened_sides.lock().unwrap().push(side);
                    Ok(playback)
                }),
            };
            // The app's `seek exact` then `play`, both forwarded while the
            // warm-up has not opened the device yet.
            assert!(control.apply(
                AudioCtl::Transport(TransportCommand::Seek {
                    time: playhead,
                    mode: SeekMode::Exact,
                }),
                None,
            ));
            assert!(control.playback.is_none(), "the seek alone opens nothing");
            assert_eq!(control.paused_at, playhead.get());
            assert!(control.apply(AudioCtl::Transport(start), None));
            assert!(control.playback.is_some(), "{start:?} opens the device");
            let problems = control.status.lock().unwrap().problems.clone();
            assert!(problems.is_empty(), "{start:?}: {problems:?}");
            let clock = control.playback.as_ref().unwrap().clock().unwrap();
            assert_eq!(clock.media_time, playhead, "{start:?}: {clock:?}");

            let mut side = sides.lock().unwrap().pop().unwrap();
            let host_start = pm_audio::clock::host_now_us();
            let mut out = vec![0.0; 256 * 2];
            let (mut frame, mut first_heard) = (0u64, None);
            let deadline = Instant::now() + Duration::from_secs(10);
            // Up to half a second of device time, paced like a device: the
            // start waits for its voices (pre-roll), then the tone is the
            // first thing heard. From 0 it would be 2 s of silence.
            while frame < rate as u64 / 2 && Instant::now() < deadline {
                side.callback(&mut out, 2, host_start + frame * 1_000_000 / rate as u64);
                if let Some(sample) = out.chunks_exact(2).map(|p| p[0]).find(|s| *s != 0.0) {
                    first_heard = Some(sample);
                    break;
                }
                frame += 256;
                std::thread::sleep(Duration::from_micros(256 * 1_000_000 / rate as u64));
            }
            let clock = control.playback.as_ref().unwrap().clock().unwrap();
            assert!(clock.media_time >= playhead, "{start:?}: {clock:?}");
            assert!(
                first_heard.is_some_and(|s| (s - 0.5).abs() < 1e-3),
                "{start:?}: first heard {first_heard:?} at frame {frame}"
            );
            control.shutdown();
            drop(side);
            for cache in caches.lock().unwrap().drain(..) {
                cache.shutdown();
            }
        }
    }

    /// A held Play is timed only by the start naming it: a start the render
    /// thread sent for an earlier Play (Play, Pause and Play again while it
    /// was busy) reaches the audio after the newer Play and is ignored, and
    /// the newer Play is heard at its own start.
    #[test]
    fn a_stale_start_never_times_a_newer_held_play() {
        use pm_audio::playback::DeviceSide;

        let rate = 48_000u32;
        let directory = tempfile::Builder::new()
            .prefix("pm-node-audio-held-start-")
            .tempdir()
            .unwrap();
        let file = directory.path().join("tone.wav");
        write_wav(
            &file,
            rate,
            &[vec![0.5; rate as usize * 2], vec![0.0; rate as usize * 2]],
        );
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":30,"dur":2,"layers":[{}],"comps":{{}},"assets":{{}},"params":{{}}}}"#,
            clip("tone", "a").replace(r#""dur":1"#, r#""dur":2"#),
        );
        let sides: Arc<Mutex<Vec<DeviceSide>>> = Arc::default();
        let caches: Arc<Mutex<Vec<Arc<SourceCache>>>> = Arc::default();
        let (opened_sides, opened_caches) = (sides.clone(), caches.clone());
        let (_tx, rx) = channel();
        let mut control = Control {
            rx,
            clock: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new(AudioStatus::default())),
            doc: Arc::new(pm_model::Document::new(Some(parse(&text).unwrap()), 1)),
            composition: "C".into(),
            media: MediaMap(Arc::new(std::collections::BTreeMap::from([(
                "a".to_string(),
                Some(file.clone()),
            )]))),
            playback: None,
            sim: None,
            plays: 0,
            pending_commands: VecDeque::new(),
            dirty: true,
            broken: false,
            loop_range: None,
            last_project: None,
            audio_scrub: false,
            skim: SkimGrains::default(),
            solo: None,
            levels: Box::new(|_| {}),
            last_levels: None,
            levels_running: false,
            watch_until: None,
            warm: false,
            warm_due: None,
            paused_at: 0,
            transport_running: false,
            #[cfg(feature = "kernel")]
            gain: None,
            open_device: Box::new(move |format, cache, config| {
                opened_caches.lock().unwrap().push(cache.clone());
                let (playback, side) = Playback::start_headless(format, cache, config, rate, 2, 0)?;
                opened_sides.lock().unwrap().push(side);
                Ok(playback)
            }),
        };
        let play = TransportCommand::Play {
            rate: PlaybackRate::NORMAL,
        };
        assert!(control.apply(AudioCtl::Transport(play), None));
        assert!(control.apply(AudioCtl::Transport(TransportCommand::Pause), None));
        assert!(control.apply(AudioCtl::Transport(play), None));
        let host_start = pm_audio::clock::host_now_us();
        // The first Play's start, now stale, then the second's.
        let at = host_start + 400_000;
        assert!(control.apply(
            AudioCtl::StartAt {
                play: 1,
                at: host_start as i64,
            },
            None,
        ));
        assert!(control.apply(
            AudioCtl::StartAt {
                play: 2,
                at: at as i64,
            },
            None,
        ));
        let mut side = sides.lock().unwrap().pop().unwrap();
        let mut out = vec![0.0; 256 * 2];
        let (mut frame, mut heard) = (0u64, None);
        // Paced like a device (no output latency): the frame whose
        // callback host time plus its index is when it is heard.
        while frame < u64::from(rate) && heard.is_none() {
            let host = host_start + frame * 1_000_000 / u64::from(rate);
            side.callback(&mut out, 2, host);
            heard = out
                .chunks_exact(2)
                .position(|p| p[0] != 0.0)
                .map(|i| host + (i as u64 * 1_000_000).div_ceil(u64::from(rate)));
            frame += 256;
            std::thread::sleep(Duration::from_micros(256 * 1_000_000 / u64::from(rate)));
        }
        let heard = heard.expect("the second Play is heard");
        assert!(
            heard.abs_diff(at) <= 50,
            "heard at {heard}, its start {at} (the stale one {host_start})"
        );
        control.shutdown();
        drop(side);
        for cache in caches.lock().unwrap().drain(..) {
            cache.shutdown();
        }
    }

    /// The output device rests through a long pause and takes a while to
    /// start again. A Play that wakes it is heard from the playhead, not from
    /// where the start it asked for would be by the device's first buffer.
    #[test]
    fn a_play_that_wakes_the_device_is_heard_from_the_playhead() {
        use pm_audio::playback::DeviceSide;

        let rate = 48_000u32;
        let directory = tempfile::Builder::new()
            .prefix("pm-node-audio-wake-")
            .tempdir()
            .unwrap();
        // The level says how far into the clip a sample is: 0.1 + 0.4 a second.
        let file = directory.path().join("ramp.wav");
        let ramp: Vec<f32> = (0..rate as usize * 2)
            .map(|i| 0.1 + 0.4 * i as f32 / rate as f32)
            .collect();
        write_wav(&file, rate, &[ramp, vec![0.0; rate as usize * 2]]);
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":30,"dur":2,"layers":[{}],"comps":{{}},"assets":{{}},"params":{{}}}}"#,
            clip("ramp", "a").replace(r#""dur":1"#, r#""dur":2"#),
        );
        for forwarded in [false, true] {
            let sides: Arc<Mutex<Vec<DeviceSide>>> = Arc::default();
            let caches: Arc<Mutex<Vec<Arc<SourceCache>>>> = Arc::default();
            let (opened_sides, opened_caches) = (sides.clone(), caches.clone());
            let (_tx, rx) = channel();
            let mut control = Control {
                rx,
                clock: Arc::new(Mutex::new(None)),
                status: Arc::new(Mutex::new(AudioStatus::default())),
                doc: Arc::new(pm_model::Document::new(Some(parse(&text).unwrap()), 1)),
                composition: "C".into(),
                media: MediaMap(Arc::new(std::collections::BTreeMap::from([(
                    "a".to_string(),
                    Some(file.clone()),
                )]))),
                playback: None,
                sim: None,
                plays: 0,
                pending_commands: VecDeque::new(),
                dirty: true,
                broken: false,
                loop_range: None,
                last_project: None,
                audio_scrub: false,
                skim: SkimGrains::default(),
                solo: None,
                levels: Box::new(|_| {}),
                last_levels: None,
                levels_running: false,
                watch_until: None,
                warm: false,
                warm_due: None,
                paused_at: 0,
                transport_running: false,
                #[cfg(feature = "kernel")]
                gain: None,
                open_device: Box::new(move |format, cache, config| {
                    opened_caches.lock().unwrap().push(cache.clone());
                    let (playback, side) =
                        Playback::start_headless(format, cache, config, rate, 2, 0)?;
                    opened_sides.lock().unwrap().push(side);
                    Ok(playback)
                }),
            };
            assert!(control.open());
            control.playback.as_ref().unwrap().pause_device();
            let asked = pm_audio::clock::host_now_us();
            let at = asked as i64 + crate::clock::PREROLL_US;
            let normal = PlaybackRate::NORMAL;
            if forwarded {
                let play = TransportCommand::Play { rate: normal };
                assert!(control.apply(AudioCtl::Transport(play), None));
                assert!(control.apply(AudioCtl::StartAt { play: 1, at }, None));
            } else {
                let play = AudioCtl::Play { from: 0, rate: normal, at };
                assert!(control.apply(play, None));
            }
            // The device's first buffer comes 400 ms after the Play.
            let first = asked + 400_000;
            std::thread::sleep(Duration::from_micros(
                first.saturating_sub(pm_audio::clock::host_now_us()),
            ));
            let mut side = sides.lock().unwrap().pop().unwrap();
            let mut out = vec![0.0; 256 * 2];
            let (mut frame, mut heard) = (0u64, None);
            while frame < u64::from(rate) && heard.is_none() {
                side.callback(&mut out, 2, first + frame * 1_000_000 / u64::from(rate));
                heard = out.chunks_exact(2).map(|p| p[0]).find(|s| *s > 0.09);
                frame += 256;
                std::thread::sleep(Duration::from_micros(256 * 1_000_000 / u64::from(rate)));
            }
            control.shutdown();
            drop(side);
            for cache in caches.lock().unwrap().drain(..) {
                cache.shutdown();
            }
            let into = (heard.expect("the Play is heard") - 0.1) / 0.4;
            assert!(
                into < 0.02,
                "forwarded {forwarded}: first heard {into:.3} s into the clip"
            );
        }
    }

    /// The status polls every 33 ms while a bad block fails each segment
    /// and a stuck decoder drops its voice (A3): each message is listed
    /// once, and a problem listed before (a media resolve) stays.
    #[test]
    fn recurring_render_errors_are_listed_once() {
        struct ShutdownCache(Arc<SourceCache>);
        impl Drop for ShutdownCache {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }

        let rate = 48_000u32;
        let directory = tempfile::Builder::new()
            .prefix("pm-node-audio-problems-")
            .tempdir()
            .unwrap();
        let dir = directory.path();
        let (good_file, bad_file, late_file) = (
            dir.join("good.wav"),
            dir.join("bad.wav"),
            dir.join("late.wav"),
        );
        let n = rate as usize;
        write_wav(&good_file, rate, &[vec![0.25; n], vec![0.0; n]]);
        write_wav(&bad_file, rate, &[vec![0.3; n], vec![0.3; n]]);
        write_wav(&late_file, rate, &[vec![0.0; n], vec![0.2; n]]);
        let cache = SourceCache::new(64 << 20, 2);
        let _decode_workers = ShutdownCache(cache.clone());
        let good = cache.open(&good_file, None).unwrap();
        cache.block(&good, 0, true).unwrap();
        let bad = cache.open(&bad_file, None).unwrap();
        cache.set_decode_failing(&bad, true);
        let late = cache.open(&late_file, None).unwrap();
        cache.set_decode_blocked(&late, true);
        let (playback, mut side) = Playback::start_headless(
            MixFormat::stereo(rate),
            cache.clone(),
            PlaybackConfig {
                preroll_ms: 0,
                preroll_wait_ms: 0,
                ..PlaybackConfig::default()
            },
            rate,
            2,
            5_000,
        )
        .unwrap();
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":30,"dur":1,"layers":[{},{},{}],"comps":{{}},"assets":{{}},"params":{{}}}}"#,
            clip("good", "g"),
            clip("bad", "b"),
            clip("late", "s"),
        );
        let doc = pm_model::Document::new(Some(parse(&text).unwrap()), 1);
        let resolver = |id: &str| {
            Some(match id {
                "g" => good_file.clone(),
                "b" => bad_file.clone(),
                _ => late_file.clone(),
            })
        };
        assert!(
            playback
                .set_project(Arc::new(doc), "C", &resolver)
                .unwrap()
                .is_empty()
        );
        let status = Mutex::new(AudioStatus {
            problems: vec!["m (/media/m.wav): file not found".into()],
            ..AudioStatus::default()
        });
        playback
            .command(TransportCommand::Play {
                rate: PlaybackRate::NORMAL,
            })
            .unwrap();
        let host_start = pm_audio::clock::host_now_us();
        let mut out = vec![0.0; 256 * 2];
        let mut frame = 0u64;
        let mut heard = false;
        // Half a second of device time past the 120 ms bound, one status
        // report per buffer (far more often than the real 33 ms).
        while frame < rate as u64 / 2 {
            side.callback(&mut out, 2, host_start + frame * 1_000_000 / rate as u64);
            heard |= out.chunks_exact(2).any(|p| p[0] == 0.25);
            frame += 256;
            report_playback(&status, &playback);
            std::thread::sleep(Duration::from_millis(1));
        }
        cache.set_decode_blocked(&late, false);
        let status = status.into_inner().unwrap();
        assert!(heard, "the good voice plays on");
        assert!(status.starved_renders > 0);
        let problems = &status.problems;
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert_eq!(problems[0], "m (/media/m.wav): file not found");
        assert_eq!(
            problems.iter().filter(|p| p.starts_with("bad:")).count(),
            1,
            "{problems:?}"
        );
        assert_eq!(
            problems
                .iter()
                .filter(|p| p.contains("exceeded 120 ms") && p.ends_with(": late"))
                .count(),
            1,
            "{problems:?}"
        );
        drop(playback);
    }
}

#[cfg(test)]
mod skim_tests {
    use super::*;

    fn control() -> (Control, Arc<SourceCache>) {
        let cache = SourceCache::new(1 << 20, 0);
        let (playback, _side) = Playback::start_headless(
            MixFormat::stereo(48_000),
            cache.clone(),
            PlaybackConfig::default(),
            48_000,
            2,
            0,
        )
        .unwrap();
        let (_tx, rx) = channel();
        let control = Control {
            rx,
            clock: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new(AudioStatus::default())),
            doc: Arc::new(pm_model::Document::new(None, 1)),
            composition: "C".into(),
            media: MediaMap::default(),
            playback: Some(playback),
            sim: None,
            plays: 0,
            pending_commands: VecDeque::new(),
            dirty: false,
            broken: false,
            loop_range: None,
            last_project: None,
            audio_scrub: false,
            skim: SkimGrains::default(),
            solo: None,
            levels: Box::new(|_| {}),
            last_levels: None,
            levels_running: false,
            watch_until: None,
            warm: false,
            warm_due: None,
            paused_at: 0,
            transport_running: false,
            #[cfg(feature = "kernel")]
            gain: None,
            open_device: default_device_opener(),
        };
        (control, cache)
    }

    /// Skim, start playback, move the pointer: the grain is declined and
    /// nothing stays due, so the control thread sleeps instead of polling
    /// with a zero timeout (review: a busy spin).
    #[test]
    fn a_declined_grain_leaves_nothing_due_and_the_control_thread_sleeps() {
        let (mut c, cache) = control();
        let skim = |c: &mut Control, at| {
            c.apply(
                AudioCtl::Skim {
                    at: Some(at),
                    rate: PlaybackRate::NORMAL,
                    grain_ms: 20,
                },
                None,
            );
        };
        c.apply(AudioCtl::SkimAudio(true), None);
        skim(&mut c, 48_000);
        c.skim_grain();
        assert!(c.skim.last.is_some(), "a grain started");
        c.transport_running = true;
        skim(&mut c, 96_000);
        std::thread::sleep(Duration::from_millis(30));
        c.skim_grain();
        // The headless device makes no levels; past the grain's levels
        // watch only the skim could keep the thread awake.
        c.watch_until = None;
        assert_eq!(c.skim.next_due(), None);
        assert!(c.wait() >= Duration::from_millis(1), "{:?}", c.wait());
        cache.shutdown();
    }

    /// Grains follow the skimmer back to back: one at a time, the next at
    /// the latest position once the playing one ends, none while it rests.
    #[test]
    fn skim_grains_chain_to_the_latest_position_and_stop_at_rest() {
        let mut g = SkimGrains {
            on: true,
            ..Default::default()
        };
        let t0 = Instant::now();
        assert_eq!(g.due(t0), None, "no skimmer");
        g.target = Some((100, PlaybackRate::NORMAL));
        assert_eq!(g.due(t0), Some((100, PlaybackRate::NORMAL)));
        g.started(100, t0);
        assert_eq!(g.due(t0), None, "the pointer rests: silence");
        assert_eq!(g.next_due(), None);
        // Moves during the grain wait for its end, then take the latest.
        g.target = Some((200, PlaybackRate::NORMAL));
        g.target = Some((300, PlaybackRate { num: -1, den: 1 }));
        assert_eq!(g.due(t0 + Duration::from_millis(30)), None);
        assert_eq!(g.next_due(), Some(t0 + g.grain));
        assert_eq!(
            g.due(t0 + g.grain),
            Some((300, PlaybackRate { num: -1, den: 1 }))
        );
        // Off: nothing, even when moved.
        g.on = false;
        assert_eq!(g.due(t0 + g.grain * 4), None);
    }
}
