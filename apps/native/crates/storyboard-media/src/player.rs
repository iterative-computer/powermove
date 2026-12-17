//! Footage playing inline: one `Player` per footage element, an `AVPlayer`
//! whose `AVPlayerItemVideoOutput` delivers BGRA frames already
//! colour-managed to SDR sRGB (VideoToolbox tone-maps HLG, PQ and Dolby
//! Vision iPhone footage on the way) and upright, at a power-of-two size
//! bucket of the size the element is drawn, never above the source.
//!
//! Three threads share the work. The control thread owns every `AVPlayer`
//! and runs the commands the canvas sends (play, seek, resize…); clips load
//! with AVFoundation's asynchronous loaders and never block it. The pump
//! thread, while anything plays or waits for a frame, asks each output for
//! the frame due a little ahead of now, wraps the decoded buffer as a Metal
//! texture through a `CVMetalTextureCache` (no copy) and publishes it with
//! the player's clock (host time to clip time). `Player::poll` on the
//! canvas's thread then only picks, from a few published frames, the newest
//! one due at the host time it draws for: no AVFoundation call, no waiting
//! on a lock another thread holds across one. AVFoundation itself needs the
//! main thread's run loop turning (it posts its players' state there), as
//! it always is in the app.
use crate::lod::{self, Lod};
use crate::{Error, Media, Picture, Result, Waker};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly, msg_send};
use objc2_av_foundation::{
    AVAsset, AVAssetTrack, AVAsynchronousKeyValueLoading, AVKeyValueStatus, AVPlayer,
    AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput,
    AVPlayerStatus, AVURLAsset, AVVideoComposition,
};
use objc2_core_foundation::{CFRetained, CFString, CGAffineTransform};
use objc2_core_media::{CMFormatDescription, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVReturnSuccess,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How far ahead of now the pump asks for frames, seconds: frames reach
/// `poll` before they are due, so a 30 fps clip on a 120 Hz display shows
/// each frame for exactly four refreshes.
const LOOKAHEAD: f64 = 0.040;
/// The pump's period while anything plays: twice a 120 Hz refresh.
const TICK: Duration = Duration::from_micros(4_166);
/// Frames kept published for `poll` to choose from.
const RING: usize = 4;
/// How long a paused player waits for a frame (after opening, a seek or a
/// resize) before the pump stops asking.
const FRAME_WAIT: Duration = Duration::from_secs(3);
/// A frame is due when its time is within this of the clock, seconds.
const DUE: f64 = 0.001;
/// How often the pump lets go of texture cache entries nobody holds.
const FLUSH: Duration = Duration::from_secs(1);

/// How a player starts.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerOptions {
    /// Start playing as soon as the clip is ready.
    pub autoplay: bool,
    pub muted: bool,
    /// 0 to 1.
    pub volume: f32,
    /// Start again at the in point after the out point.
    pub looping: bool,
    /// Silence the player that had the sound when this one starts playing
    /// or is unmuted, so one player is heard at a time. `false` mixes it
    /// with the others.
    pub exclusive_audio: bool,
    /// The in and out points, seconds; the whole clip when `None`.
    pub range: Option<(f64, f64)>,
    /// The long edge the element is drawn at, device pixels: frames come at
    /// the power-of-two bucket that covers it (`Player::set_size` follows
    /// zoom). 0 starts at the smallest bucket.
    pub drawn: f64,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self {
            autoplay: false,
            muted: false,
            volume: 1.,
            looping: true,
            exclusive_audio: true,
            range: None,
            drawn: 0.,
        }
    }
}

/// Where a player is.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// The file is being read.
    Opening,
    /// Ready to play; `Player::info` describes the clip.
    Ready,
    /// The clip can't be played; the error says why, in a sentence.
    Failed(Error),
}

/// What a clip is, read from the file before it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoInfo {
    /// Seconds.
    pub duration: f64,
    /// Upright pixel size (the track's rotation applied).
    pub width: u32,
    pub height: u32,
    /// Nominal frames a second.
    pub fps: f64,
    pub audio: bool,
    /// The video codec's name ("HEVC", "H.264", "ProRes 422"…).
    pub codec: String,
    /// HLG or PQ (shown tone-mapped to SDR).
    pub hdr: bool,
}

/// How exactly a seek lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// On the frame at the time asked.
    Exact,
    /// On the nearest frame that decodes quickly (a sync frame): for
    /// scrubbing, with an `Exact` seek when the pointer stops.
    Fast,
}

/// A decoded frame: its picture, and the clip time it shows.
#[derive(Clone, Debug)]
pub struct Frame {
    pub picture: Picture,
    pub time: f64,
}

/// Counters for benchmarks and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerStats {
    /// Frames the pump took from AVFoundation.
    pub decoded: u64,
    /// Frames `poll` handed out.
    pub delivered: u64,
    /// From opening to the first decoded frame.
    pub first_frame: Option<Duration>,
}

/// One clip playing (or ready to) for one element. Dropping it stops and
/// releases the clip; frames already handed out stay valid.
pub struct Player {
    id: u64,
    shared: Arc<Shared>,
    hub: Arc<Hub>,
    lod: Mutex<Lod>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Clock {
    host: f64,
    item: f64,
    rate: f64,
}

impl Clock {
    fn at(&self, host: f64) -> f64 {
        self.item + (host - self.host) * self.rate
    }
}

struct Published {
    clock: Clock,
    frames: VecDeque<(u64, Frame)>,
    sequence: u64,
}

struct Shared {
    path: PathBuf,
    opened: Instant,
    status: Mutex<Status>,
    info: OnceLock<VideoInfo>,
    published: Mutex<Published>,
    /// The last sequence number `poll` handed out.
    delivered: AtomicU64,
    delivered_count: AtomicU64,
    decoded: AtomicU64,
    first_frame: OnceLock<Duration>,
    /// What the caller asked for (cleared when a clip that doesn't loop
    /// reaches its end).
    playing: AtomicBool,
    /// A frame is wanted although the clip may be paused (opened, seeked,
    /// resized); the pump clears it.
    wants_frame: AtomicBool,
    /// A seek is under way: frames are not fetched until it lands.
    seeking: AtomicBool,
    /// Bumped by every seek: the pump drops frames published before it.
    generation: AtomicU64,
    /// The out point while looping (f64 bits; NaN when not looping).
    loop_out: AtomicU64,
    /// The clip time last published or asked for (f64 bits), for `time`.
    time: AtomicU64,
    /// Not muted and not silenced by another player.
    audible: AtomicBool,
    outputs: Mutex<Outputs>,
    waker: Mutex<Option<Waker>>,
}

/// The outputs the pump reads, each with the number of the player it
/// belongs to: the clip's, and a new size's waiting to take over. The
/// control thread sets `next`; the pump moves it to `current` when its
/// first frame is due. Both happen under this lock, so a swap the control
/// thread gives up is never one the pump already moved to.
#[derive(Default)]
struct Outputs {
    current: Option<(u64, Output)>,
    next: Option<(u64, Output)>,
}

impl Shared {
    fn wake(&self) {
        let waker = self.waker.lock().ok().and_then(|w| w.clone());
        if let Some(waker) = waker {
            waker();
        }
    }

    fn set_status(&self, status: Status) {
        if let Ok(mut s) = self.status.lock() {
            *s = status;
        }
        self.wake();
    }

    fn set_time(&self, t: f64) {
        self.time.store(t.to_bits(), Ordering::Relaxed);
    }

    fn loop_out(&self) -> f64 {
        f64::from_bits(self.loop_out.load(Ordering::Relaxed))
    }
}

impl Player {
    /// Opens `path` for playback. Returns at once: the file is read on the
    /// control thread, and `status` says when it is ready or why not.
    pub fn open(media: &Media, path: &Path, options: PlayerOptions) -> Self {
        let hub = media
            .shared
            .players
            .get_or_init(|| Arc::new(Hub::start(media)))
            .clone();
        let id = hub.next.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            path: path.to_path_buf(),
            opened: Instant::now(),
            status: Mutex::new(Status::Opening),
            info: OnceLock::new(),
            published: Mutex::new(Published {
                clock: Clock::default(),
                frames: VecDeque::new(),
                sequence: 0,
            }),
            delivered: AtomicU64::new(0),
            delivered_count: AtomicU64::new(0),
            decoded: AtomicU64::new(0),
            first_frame: OnceLock::new(),
            playing: AtomicBool::new(options.autoplay),
            wants_frame: AtomicBool::new(true),
            seeking: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            loop_out: AtomicU64::new(f64::NAN.to_bits()),
            time: AtomicU64::new(options.range.map_or(0., |(a, _)| a).to_bits()),
            audible: AtomicBool::new(false),
            outputs: Mutex::new(Outputs::default()),
            waker: Mutex::new(None),
        });
        let mut lod = Lod::default();
        let bucket = lod.update(options.drawn).unwrap_or(lod::MIN_BUCKET);
        hub.send(Cmd::Open {
            id,
            shared: shared.clone(),
            options,
            bucket,
        });
        Self {
            id,
            shared,
            hub,
            lod: Mutex::new(lod),
        }
    }

    pub fn path(&self) -> &Path {
        &self.shared.path
    }

    pub fn status(&self) -> Status {
        self.shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(Status::Opening)
    }

    /// The clip's facts, once it is ready.
    pub fn info(&self) -> Option<&VideoInfo> {
        self.shared.info.get()
    }

    /// Called (on a media thread) when something the canvas shows changed
    /// while it may not be redrawing: the status, the first frame, a frame
    /// after a seek or a resize while paused, playback reaching the end of
    /// a clip that doesn't loop. It must return at once (notify a view,
    /// send on a channel). Frames while playing don't call it: while
    /// `is_playing`, draw each refresh `frame_due` says one is due.
    pub fn set_waker(&self, waker: Option<Waker>) {
        if let Ok(mut w) = self.shared.waker.lock() {
            *w = waker;
        }
    }

    /// The newest frame due at `host_time` (host seconds, `host_time()`'s
    /// clock: pass the time the frame being drawn reaches the screen, such
    /// as the display link's target timestamp), if it is newer than the last
    /// one returned. Constant time; never waits for a media thread (if the
    /// pump is publishing at that instant, the frame comes next refresh).
    pub fn poll(&self, host_time: f64) -> Option<Frame> {
        let mut published = self.shared.published.try_lock().ok()?;
        let clock = published.clock;
        let at = clock.at(host_time);
        let due = |time: f64| {
            if clock.rate < 0. {
                time >= at - DUE
            } else {
                time <= at + DUE
            }
        };
        let index = published.frames.iter().rposition(|(_, f)| due(f.time))?;
        let (sequence, frame) = &published.frames[index];
        if *sequence <= self.shared.delivered.load(Ordering::Relaxed) {
            return None;
        }
        let frame = frame.clone();
        self.shared.delivered.store(*sequence, Ordering::Relaxed);
        self.shared.delivered_count.fetch_add(1, Ordering::Relaxed);
        published.frames.drain(..index);
        Some(frame)
    }

    /// Whether `poll` at `host_time` would hand out a new frame, without
    /// taking it. While the pump is publishing it may: say so.
    pub fn frame_due(&self, host_time: f64) -> bool {
        let Ok(published) = self.shared.published.try_lock() else { return true };
        let clock = published.clock;
        let at = clock.at(host_time);
        let delivered = self.shared.delivered.load(Ordering::Relaxed);
        published.frames.iter().any(|(sequence, f)| {
            *sequence > delivered && if clock.rate < 0. { f.time >= at - DUE } else { f.time <= at + DUE }
        })
    }

    /// The clip time now, seconds, from the published clock (the target of
    /// a seek under way).
    pub fn time(&self) -> f64 {
        match self.shared.published.try_lock() {
            Ok(p) if !self.shared.seeking.load(Ordering::Relaxed) && p.clock.host > 0. => {
                p.clock.at(crate::host_time())
            }
            _ => f64::from_bits(self.shared.time.load(Ordering::Relaxed)),
        }
    }

    /// Whether it is playing as asked (a clip that doesn't loop stops being
    /// played at its end).
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// Whether its sound would be heard while it plays: it has sound, is
    /// not muted, and no other player took the sound from it. The canvas
    /// can mark the element that is heard.
    pub fn is_audible(&self) -> bool {
        self.shared.audible.load(Ordering::Relaxed)
    }

    pub fn play(&self) {
        self.shared.playing.store(true, Ordering::Relaxed);
        self.hub.send(Cmd::Play(self.id));
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        self.hub.send(Cmd::Pause(self.id));
    }

    /// Moves to `seconds` (clamped to the clip). A seek asked for while one
    /// is under way waits for it, and only the latest waiting one is made,
    /// so scrubbing shows frames as fast as the decoder lands them.
    pub fn seek(&self, seconds: f64, mode: Seek) {
        self.shared.set_time(seconds);
        self.hub.send(Cmd::Seek(self.id, seconds, mode));
    }

    /// Playback speed (1 is normal; AVFoundation plays negative rates only
    /// for clips that allow it).
    pub fn set_rate(&self, rate: f32) {
        self.hub.send(Cmd::Rate(self.id, rate));
    }

    pub fn set_muted(&self, muted: bool) {
        self.hub.send(Cmd::Muted(self.id, muted));
    }

    pub fn set_volume(&self, volume: f32) {
        self.hub.send(Cmd::Volume(self.id, volume.clamp(0., 1.)));
    }

    pub fn set_looping(&self, looping: bool) {
        self.hub.send(Cmd::Looping(self.id, looping));
    }

    pub fn set_exclusive_audio(&self, exclusive: bool) {
        self.hub.send(Cmd::Exclusive(self.id, exclusive));
    }

    /// The in and out points, seconds (`None` for the whole clip).
    pub fn set_range(&self, range: Option<(f64, f64)>) {
        self.hub.send(Cmd::Range(self.id, range));
    }

    /// Follows the size the element is drawn at (long edge, device pixels).
    /// Frames change size only when the bucket does, and without a stall:
    /// the old size keeps playing until the new one has a frame.
    pub fn set_size(&self, drawn: f64) {
        let bucket = self.lod.lock().ok().and_then(|mut l| l.update(drawn));
        if let Some(bucket) = bucket {
            self.hub.send(Cmd::Resize(self.id, bucket));
        }
    }

    pub fn stats(&self) -> PlayerStats {
        PlayerStats {
            decoded: self.shared.decoded.load(Ordering::Relaxed),
            delivered: self.shared.delivered_count.load(Ordering::Relaxed),
            first_frame: self.shared.first_frame.get().copied(),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.hub.send(Cmd::Close(self.id));
    }
}

/// The two playback threads, started with the first player.
pub(crate) struct Hub {
    next: AtomicU64,
    control: Mutex<Sender<Cmd>>,
}

impl Hub {
    fn start(media: &Media) -> Self {
        let (control, commands) = mpsc::channel();
        let (pump, pumped) = mpsc::channel();
        let device = media.shared.device.clone();
        let event = media.shared.event.clone();
        let to_control = control.clone();
        std::thread::Builder::new()
            .name("storyboard-video-pump".into())
            .spawn(move || pump_thread(device, event, pumped, to_control))
            .expect("the video pump thread starts");
        let to_self = control.clone();
        std::thread::Builder::new()
            .name("storyboard-video-control".into())
            .spawn(move || control_thread(commands, to_self, pump))
            .expect("the video control thread starts");
        Self {
            next: AtomicU64::new(1),
            control: Mutex::new(control),
        }
    }

    fn send(&self, cmd: Cmd) {
        if let Ok(control) = self.control.lock() {
            let _ = control.send(cmd);
        }
    }
}

enum Cmd {
    Open {
        id: u64,
        shared: Arc<Shared>,
        options: PlayerOptions,
        bucket: u32,
    },
    Loaded(u64, Result<Loaded>),
    Play(u64),
    Pause(u64),
    Seek(u64, f64, Seek),
    SeekDone(u64),
    Rate(u64, f32),
    Muted(u64, bool),
    Volume(u64, f32),
    Looping(u64, bool),
    Exclusive(u64, bool),
    Range(u64, Option<(f64, f64)>),
    Resize(u64, u32),
    /// The player at the new size (its number) reached the time it starts
    /// from.
    SwapSeeked(u64, u64),
    /// The pump moved to the next output.
    Moved(u64),
    /// The pump saw a looping clip reach its out point.
    Loop(u64),
    Close(u64),
}

enum PumpMsg {
    Attach(u64, Arc<Shared>),
    Detach(u64),
    Wake,
}

/// A video output, made on the control thread and read by the pump.
#[derive(Clone)]
struct Output(Retained<AVPlayerItemVideoOutput>);
// SAFETY: AVPlayerItemVideoOutput is Sendable and made for display link
// threads.
unsafe impl Send for Output {}

/// AVFoundation objects that are Sendable (immutable once loaded) moving
/// between the threads that load and play them.
struct Sendable<T>(T);
// SAFETY: only used for AVURLAsset, AVAssetTrack and AVVideoComposition,
// which AVFoundation declares Sendable.
unsafe impl<T> Send for Sendable<T> {}

struct Loaded {
    asset: Sendable<Retained<AVURLAsset>>,
    /// Applies the track's rotation, for clips that have one.
    composition: Option<Sendable<Retained<AVVideoComposition>>>,
    info: VideoInfo,
}

/// One player on the control thread.
struct Controlled {
    shared: Arc<Shared>,
    options: PlayerOptions,
    bucket: u32,
    rate: f32,
    source: Option<Loaded>,
    av: Option<Av>,
    /// A player at the new size getting ready to take over (see `resize`).
    swap: Option<Swap>,
    swaps: u64,
    /// How far ahead of the playhead a swap starts, seconds; doubled when a
    /// swap's seek was too slow.
    lead: f64,
    /// A resize waits for the playhead to leave the end of a loop.
    resize_later: bool,
    seeking: bool,
    chase: Option<(f64, Seek)>,
    /// Silenced because another player took the sound.
    ducked: bool,
}

/// One `AVPlayer` with its item and its one output, at one size.
struct Av {
    /// 0 for the first; each swap's player has the next number.
    number: u64,
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    output: Retained<AVPlayerItemVideoOutput>,
    size: (u32, u32),
}

struct Swap {
    av: Av,
    /// The clip time it starts from.
    target: f64,
    started: Instant,
    /// Its seek landed.
    seeked: bool,
    /// Started and handed to the pump.
    offered: bool,
}

/// The lead a swap starts with: an exact seek into 4K HEVC decodes from
/// the sync frame before it, a few hundred milliseconds at worst.
const SWAP_LEAD: f64 = 0.5;

fn control_thread(commands: Receiver<Cmd>, to_self: Sender<Cmd>, pump: Sender<PumpMsg>) {
    let mut players: HashMap<u64, Controlled> = HashMap::new();
    let mut audio: Option<u64> = None;
    let mut last_check = Instant::now();
    loop {
        let readying = players
            .values()
            .any(|p| p.swap.as_ref().is_some_and(|s| s.seeked && !s.offered));
        let wait = if readying {
            Duration::from_millis(2)
        } else {
            Duration::from_millis(250)
        };
        let cmd = match commands.recv_timeout(wait) {
            Ok(cmd) => Some(cmd),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        objc2::rc::autoreleasepool(|_| {
            if let Some(cmd) = cmd {
                control(cmd, &mut players, &mut audio, &to_self, &pump);
            }
            if readying {
                for (id, p) in players.iter_mut() {
                    offer_swap(*id, p, &to_self, &pump);
                }
            }
            if last_check.elapsed() >= Duration::from_millis(250) {
                last_check = Instant::now();
                for (id, p) in players.iter_mut() {
                    check(*id, p, &to_self);
                }
            }
        });
    }
    for (_, p) in players.drain() {
        close(p);
    }
}

fn mtm() -> MainThreadMarker {
    // SAFETY: AVPlayer and AVPlayerItem may be used from any thread since
    // macOS 13 (their headers); Swift's main-actor annotation is about
    // Sendable isolation. Each one lives on the control thread only.
    unsafe { MainThreadMarker::new_unchecked() }
}

pub(crate) fn time(seconds: f64) -> CMTime {
    // SAFETY: arithmetic on a value type.
    unsafe { CMTime::with_seconds(seconds, 600_000) }
}

pub(crate) fn seconds(t: CMTime) -> Option<f64> {
    // SAFETY: as above.
    (t.flags.contains(CMTimeFlags::Valid)).then(|| unsafe { t.seconds() })
}

fn current(av: &Av) -> Option<f64> {
    // SAFETY: the control thread's player.
    seconds(unsafe { av.player.currentTime() })
}

fn control(
    cmd: Cmd,
    players: &mut HashMap<u64, Controlled>,
    audio: &mut Option<u64>,
    to_self: &Sender<Cmd>,
    pump: &Sender<PumpMsg>,
) {
    match cmd {
        Cmd::Open {
            id,
            shared,
            options,
            bucket,
        } => {
            let path = shared.path.clone();
            players.insert(
                id,
                Controlled {
                    shared,
                    rate: 1.,
                    options,
                    bucket,
                    source: None,
                    av: None,
                    swap: None,
                    swaps: 0,
                    lead: SWAP_LEAD,
                    resize_later: false,
                    seeking: false,
                    chase: None,
                    ducked: false,
                },
            );
            load(id, &path, to_self.clone());
        }
        Cmd::Loaded(id, result) => {
            let Some(p) = players.get_mut(&id) else {
                return;
            };
            match result {
                Err(error) => p.shared.set_status(Status::Failed(error)),
                Ok(loaded) => {
                    let _ = p.shared.info.set(loaded.info.clone());
                    p.source = Some(loaded);
                    start(id, p, to_self, pump);
                    if p.shared.playing.load(Ordering::Relaxed) {
                        play(id, players, audio, to_self);
                    }
                    if let Some(p) = players.get(&id) {
                        p.shared.set_status(Status::Ready);
                    }
                    let _ = pump.send(PumpMsg::Wake);
                }
            }
        }
        Cmd::Play(id) => {
            play(id, players, audio, to_self);
            let _ = pump.send(PumpMsg::Wake);
        }
        Cmd::Pause(id) => {
            if let Some(p) = players.get_mut(&id) {
                settle_swap(p);
                if let Some(av) = &p.av {
                    // SAFETY: the control thread's player.
                    unsafe { av.player.pause() };
                }
                resize(id, p, to_self);
            }
            if *audio == Some(id) {
                *audio = None;
            }
        }
        Cmd::Seek(id, t, mode) => {
            if let Some(p) = players.get_mut(&id) {
                if p.seeking || p.av.is_none() {
                    p.chase = Some((t, mode));
                } else {
                    seek(id, p, t, mode, to_self);
                }
            }
        }
        Cmd::SeekDone(id) => {
            if let Some(p) = players.get_mut(&id) {
                p.seeking = false;
                if let Some((t, mode)) = p.chase.take() {
                    seek(id, p, t, mode, to_self);
                } else {
                    if p.shared.playing.load(Ordering::Relaxed)
                        && let Some(av) = &p.av
                    {
                        // A clip played from its end was still stopped there
                        // when it was asked to play.
                        // SAFETY: the control thread's player.
                        unsafe {
                            if av.player.rate() == 0. {
                                av.player.setRate(p.rate);
                            }
                        }
                    }
                    p.shared.wants_frame.store(true, Ordering::Release);
                    p.shared.seeking.store(false, Ordering::Release);
                    let _ = pump.send(PumpMsg::Wake);
                    resize(id, p, to_self);
                }
            }
        }
        Cmd::Rate(id, rate) => {
            if let Some(p) = players.get_mut(&id) {
                p.rate = rate;
                settle_swap(p);
                if let Some(av) = &p.av
                    && p.shared.playing.load(Ordering::Relaxed)
                {
                    // SAFETY: the control thread's player.
                    unsafe { av.player.setRate(rate) };
                }
                resize(id, p, to_self);
            }
        }
        Cmd::Muted(id, muted) => {
            let playing = players.get_mut(&id).map(|p| {
                p.options.muted = muted;
                p.shared.playing.load(Ordering::Relaxed)
            });
            if !muted && playing == Some(true) {
                take_audio(id, players, audio);
            } else if let Some(p) = players.get(&id) {
                apply_audio(p);
            }
        }
        Cmd::Volume(id, volume) => {
            if let Some(p) = players.get_mut(&id) {
                p.options.volume = volume;
                apply_audio(p);
            }
        }
        Cmd::Looping(id, looping) => {
            if let Some(p) = players.get_mut(&id) {
                p.options.looping = looping;
                settle_swap(p);
                if let Some(av) = &p.av {
                    apply_range(&p.options, &p.shared, av);
                }
                resize(id, p, to_self);
            }
        }
        Cmd::Exclusive(id, exclusive) => {
            if let Some(p) = players.get_mut(&id) {
                p.options.exclusive_audio = exclusive;
                if !exclusive {
                    p.ducked = false;
                    apply_audio(p);
                }
            }
            if !exclusive && *audio == Some(id) {
                *audio = None;
            }
        }
        Cmd::Range(id, range) => {
            if let Some(p) = players.get_mut(&id) {
                p.options.range = range.filter(|(a, b)| b > a);
                settle_swap(p);
                if let Some(av) = &p.av {
                    apply_range(&p.options, &p.shared, av);
                }
                let now = p.av.as_ref().and_then(current);
                match (now, p.options.range) {
                    (Some(now), Some((start, end))) if !(start..end).contains(&now) => {
                        if p.seeking {
                            p.chase = Some((start, Seek::Exact));
                        } else {
                            seek(id, p, start, Seek::Exact, to_self);
                        }
                    }
                    _ => resize(id, p, to_self),
                }
            }
        }
        Cmd::Resize(id, bucket) => {
            if let Some(p) = players.get_mut(&id) {
                p.bucket = bucket;
                resize(id, p, to_self);
            }
        }
        Cmd::SwapSeeked(id, number) => {
            if let Some(p) = players.get_mut(&id) {
                swap_seeked(id, p, number, to_self, pump);
            }
        }
        Cmd::Moved(id) => {
            if let Some(p) = players.get_mut(&id)
                && moved(p)
            {
                settle_swap(p);
            }
        }
        Cmd::Loop(id) => {
            if let Some(p) = players.get_mut(&id)
                && p.options.looping
                && !p.seeking
            {
                let start = p.options.range.map_or(0., |(a, _)| a);
                seek(id, p, start, Seek::Exact, to_self);
            }
        }
        Cmd::Close(id) => {
            if let Some(p) = players.remove(&id) {
                close(p);
            }
            if *audio == Some(id) {
                *audio = None;
            }
            let _ = pump.send(PumpMsg::Detach(id));
        }
    }
}

/// The output settings: BGRA in IOSurfaces Metal can sample, at `size`,
/// colour-matched to SDR sRGB (HDR sources are tone-mapped by
/// VideoToolbox).
fn output(size: (u32, u32)) -> Retained<AVPlayerItemVideoOutput> {
    use objc2_av_foundation::{
        AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
        AVVideoTransferFunction_IEC_sRGB, AVVideoTransferFunctionKey,
        AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
    };
    use objc2_core_video::{
        kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
        kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
    };
    let ns = |key: &'static CFString| -> &'static NSString {
        // SAFETY: CFString and NSString are toll-free bridged.
        unsafe { &*(key as *const CFString).cast::<NSString>() }
    };
    let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
    let width = NSNumber::new_u32(size.0);
    let height = NSNumber::new_u32(size.1);
    let yes = NSNumber::new_bool(true);
    let surface = NSDictionary::<NSString, AnyObject>::new();
    // SAFETY: constant keys and values; all exist on macOS 15 and later.
    let colour = unsafe {
        match (
            AVVideoColorPrimariesKey,
            AVVideoTransferFunctionKey,
            AVVideoYCbCrMatrixKey,
            AVVideoColorPrimaries_ITU_R_709_2,
            AVVideoTransferFunction_IEC_sRGB,
            AVVideoYCbCrMatrix_ITU_R_709_2,
            AVVideoColorPropertiesKey,
        ) {
            (Some(p), Some(t), Some(m), Some(p709), Some(srgb), Some(m709), Some(key)) => Some((
                key,
                NSDictionary::<NSString, NSString>::from_slices(&[p, t, m], &[p709, srgb, m709]),
            )),
            _ => None,
        }
    };
    fn any<T: AsRef<AnyObject> + ?Sized>(object: &T) -> &AnyObject {
        object.as_ref()
    }
    // SAFETY: constant CoreVideo keys.
    let mut keys: Vec<&NSString> = unsafe {
        vec![
            ns(kCVPixelBufferPixelFormatTypeKey),
            ns(kCVPixelBufferWidthKey),
            ns(kCVPixelBufferHeightKey),
            ns(kCVPixelBufferMetalCompatibilityKey),
            ns(kCVPixelBufferIOSurfacePropertiesKey),
        ]
    };
    let mut values: Vec<&AnyObject> = vec![
        any(&*format),
        any(&*width),
        any(&*height),
        any(&*yes),
        any(&*surface),
    ];
    if let Some((key, colour)) = &colour {
        keys.push(key);
        values.push(any(&**colour));
    }
    let settings = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
    // SAFETY: uncompressed pixel buffer settings, as the initializer asks.
    unsafe {
        AVPlayerItemVideoOutput::initWithOutputSettings(
            AVPlayerItemVideoOutput::alloc(),
            Some(&settings),
        )
    }
}

/// Reads the clip's facts with AVFoundation's asynchronous loaders, one
/// step after another on AVFoundation's threads; the answer comes back to
/// the control thread as `Cmd::Loaded`.
fn load(id: u64, path: &Path, to_control: Sender<Cmd>) {
    if let Err(error) = Error::check_file(path) {
        let _ = to_control.send(Cmd::Loaded(id, Err(error)));
        return;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let no = NSNumber::new_bool(false);
    // SAFETY: a file URL and an AVURLAsset option.
    let asset = unsafe {
        let options = NSDictionary::<NSString, AnyObject>::from_slices(
            &[objc2_av_foundation::AVURLAssetPreferPreciseDurationAndTimingKey],
            &[no.as_ref()],
        );
        AVURLAsset::URLAssetWithURL_options(&url, Some(&options))
    };
    let keys = strings(&["playable", "duration", "tracks"]);
    let path = path.to_path_buf();
    let step = Cell::new(Some((Sendable(asset.clone()), to_control)));
    let block = RcBlock::new(move || {
        if let Some((asset, to_control)) = step.take() {
            load_audio(id, path.clone(), asset, to_control);
        }
    });
    // SAFETY: AVAsset keys; AVFoundation calls the block once.
    unsafe { asset.loadValuesAsynchronouslyForKeys_completionHandler(&keys, Some(&block)) };
}

/// What the clip at `path` is, read on the calling thread: it waits for
/// AVFoundation's loaders (milliseconds for a local file, at most
/// `LOAD_WAIT`). For sizing an element as its file lands; a player reads
/// the same facts without waiting (`Player::info`).
pub fn info(path: &Path) -> Result<VideoInfo> {
    Error::check_file(path)?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: a file URL, no options.
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
    let (done, loaded) = mpsc::channel();
    let block = RcBlock::new(move || {
        let _ = done.send(());
    });
    // SAFETY: AVAsset keys; AVFoundation calls the block once.
    unsafe {
        asset.loadValuesAsynchronouslyForKeys_completionHandler(
            &strings(&["playable", "duration", "tracks"]),
            Some(&block),
        )
    };
    if loaded.recv_timeout(LOAD_WAIT).is_err() {
        // SAFETY: a live asset.
        unsafe { asset.cancelLoading() };
        return Err(Error::Unreadable {
            path: path.to_path_buf(),
            detail: "reading it took too long.".into(),
        });
    }
    for key in ["duration", "tracks"] {
        let (status, error) = key_status(&asset, key);
        if status != AVKeyValueStatus::Loaded {
            return Err(asset_error(path, error.as_deref()));
        }
    }
    // SAFETY: "tracks" is loaded, so reading them does not block.
    #[allow(deprecated)]
    let (videos, audios) = unsafe {
        (
            asset.tracksWithMediaType(objc2_av_foundation::AVMediaTypeVideo.expect("AVMediaTypeVideo")),
            asset.tracksWithMediaType(objc2_av_foundation::AVMediaTypeAudio.expect("AVMediaTypeAudio")),
        )
    };
    let track = videos
        .firstObject()
        .ok_or_else(|| Error::NoVideo(path.to_path_buf()))?;
    let (done, loaded) = mpsc::channel();
    let block = RcBlock::new(move || {
        let _ = done.send(());
    });
    // SAFETY: AVAssetTrack keys; AVFoundation calls the block once.
    unsafe {
        track.loadValuesAsynchronouslyForKeys_completionHandler(
            &strings(&[
                "playable",
                "naturalSize",
                "preferredTransform",
                "nominalFrameRate",
                "formatDescriptions",
            ]),
            Some(&block),
        )
    };
    if loaded.recv_timeout(LOAD_WAIT).is_err() {
        return Err(Error::Unreadable {
            path: path.to_path_buf(),
            detail: "reading it took too long.".into(),
        });
    }
    describe(path, &asset, &track, audios.count() > 0).map(|(info, _)| info)
}

/// The longest `info` waits for AVFoundation to read a clip.
const LOAD_WAIT: Duration = Duration::from_secs(10);

pub(crate) fn strings(keys: &[&str]) -> Retained<NSArray<NSString>> {
    let keys: Vec<_> = keys.iter().map(|k| NSString::from_str(k)).collect();
    NSArray::from_retained_slice(&keys)
}

pub(crate) fn key_status(
    object: &AnyObject,
    key: &str,
) -> (AVKeyValueStatus, Option<Retained<NSError>>) {
    let key = NSString::from_str(key);
    let mut error: Option<Retained<NSError>> = None;
    // SAFETY: `statusOfValueForKey:error:` of an AVAsset or AVAssetTrack.
    let status: AVKeyValueStatus =
        unsafe { msg_send![object, statusOfValueForKey: &*key, error: Some(&mut error)] };
    (status, error)
}

fn load_audio(
    id: u64,
    path: PathBuf,
    asset: Sendable<Retained<AVURLAsset>>,
    to_control: Sender<Cmd>,
) {
    for key in ["playable", "duration", "tracks"] {
        let (status, error) = key_status(&asset.0, key);
        if status != AVKeyValueStatus::Loaded {
            let _ = to_control.send(Cmd::Loaded(id, Err(asset_error(&path, error.as_deref()))));
            return;
        }
    }
    let asset_ref = asset.0.clone();
    let step = Cell::new(Some((asset, to_control)));
    let block = RcBlock::new(move |tracks: *mut NSArray<AVAssetTrack>, _: *mut NSError| {
        // SAFETY: AVFoundation passes an array or null.
        let audio = unsafe { tracks.as_ref() }.is_some_and(|t| t.count() > 0);
        if let Some((asset, to_control)) = step.take() {
            load_video(id, path.clone(), asset, audio, to_control);
        }
    });
    // SAFETY: a media type; AVFoundation calls the block once.
    unsafe {
        asset_ref.loadTracksWithMediaType_completionHandler(
            objc2_av_foundation::AVMediaTypeAudio.expect("AVMediaTypeAudio"),
            &block,
        )
    };
}

fn load_video(
    id: u64,
    path: PathBuf,
    asset: Sendable<Retained<AVURLAsset>>,
    audio: bool,
    to_control: Sender<Cmd>,
) {
    let asset_ref = asset.0.clone();
    let step = Cell::new(Some((asset, to_control)));
    let block = RcBlock::new(
        move |tracks: *mut NSArray<AVAssetTrack>, error: *mut NSError| {
            let Some((asset, to_control)) = step.take() else {
                return;
            };
            // SAFETY: AVFoundation passes an array or null, an error or null.
            let (tracks, error) = unsafe { (tracks.as_ref(), error.as_ref()) };
            let Some(track) = tracks.and_then(|t| t.firstObject()) else {
                let error = match error {
                    Some(e) => asset_error(&path, Some(e)),
                    None => Error::NoVideo(path.clone()),
                };
                let _ = to_control.send(Cmd::Loaded(id, Err(error)));
                return;
            };
            load_track(id, path.clone(), asset, Sendable(track), audio, to_control);
        },
    );
    // SAFETY: as above.
    unsafe {
        asset_ref.loadTracksWithMediaType_completionHandler(
            objc2_av_foundation::AVMediaTypeVideo.expect("AVMediaTypeVideo"),
            &block,
        )
    };
}

fn load_track(
    id: u64,
    path: PathBuf,
    asset: Sendable<Retained<AVURLAsset>>,
    track: Sendable<Retained<AVAssetTrack>>,
    audio: bool,
    to_control: Sender<Cmd>,
) {
    let keys = strings(&[
        "playable",
        "naturalSize",
        "preferredTransform",
        "nominalFrameRate",
        "formatDescriptions",
    ]);
    let track_ref = track.0.clone();
    let step = Cell::new(Some((asset, track, to_control)));
    let block = RcBlock::new(move || {
        let Some((asset, track, to_control)) = step.take() else {
            return;
        };
        let described = describe(&path, &asset.0, &track.0, audio);
        match described {
            Err(error) => {
                let _ = to_control.send(Cmd::Loaded(id, Err(error)));
            }
            Ok((info, false)) => {
                let loaded = Loaded {
                    asset,
                    composition: None,
                    info,
                };
                let _ = to_control.send(Cmd::Loaded(id, Ok(loaded)));
            }
            Ok((info, true)) => compose(id, asset, info, to_control),
        }
    });
    // SAFETY: AVAssetTrack keys; AVFoundation calls the block once.
    unsafe { track_ref.loadValuesAsynchronouslyForKeys_completionHandler(&keys, Some(&block)) };
}

/// A rotated clip plays through a video composition that applies its
/// track's transform, so its frames arrive upright.
fn compose(
    id: u64,
    asset: Sendable<Retained<AVURLAsset>>,
    info: VideoInfo,
    to_control: Sender<Cmd>,
) {
    let asset_ref = asset.0.clone();
    let step = Cell::new(Some((asset, info, to_control)));
    let block = RcBlock::new(
        move |composition: *mut AVVideoComposition, _: *mut NSError| {
            let Some((asset, info, to_control)) = step.take() else {
                return;
            };
            // SAFETY: AVFoundation passes a composition or null.
            let composition = unsafe { Retained::retain(composition) }.map(Sendable);
            let loaded = Loaded {
                asset,
                composition,
                info,
            };
            let _ = to_control.send(Cmd::Loaded(id, Ok(loaded)));
        },
    );
    let asset: &AVAsset = &asset_ref;
    // SAFETY: a loaded asset; AVFoundation calls the block once.
    unsafe {
        AVVideoComposition::videoCompositionWithPropertiesOfAsset_completionHandler(asset, &block)
    };
}

/// The clip's facts from its loaded keys, and whether it is rotated.
fn describe(
    path: &Path,
    asset: &AVURLAsset,
    track: &AVAssetTrack,
    audio: bool,
) -> Result<(VideoInfo, bool)> {
    for key in [
        "naturalSize",
        "preferredTransform",
        "nominalFrameRate",
        "formatDescriptions",
    ] {
        let (status, error) = key_status(track, key);
        if status != AVKeyValueStatus::Loaded {
            return Err(asset_error(path, error.as_deref()));
        }
    }
    // SAFETY: the keys above are loaded, so reading them does not block.
    #[allow(deprecated)]
    let (playable, natural, transform, fps, formats, duration) = unsafe {
        (
            track.isPlayable(),
            track.naturalSize(),
            track.preferredTransform(),
            track.nominalFrameRate(),
            track.formatDescriptions(),
            asset.duration(),
        )
    };
    let format = formats.firstObject().map(|f| {
        // SAFETY: AVAssetTrack's format descriptions are CMFormatDescriptions.
        let f: &CMFormatDescription = unsafe { &*(Retained::as_ptr(&f).cast()) };
        // SAFETY: a live format description.
        let codec = codec_name(unsafe { f.media_sub_type() });
        let hdr = transfer(f).is_some_and(|t| t == "ITU_R_2100_HLG" || t == "SMPTE_ST_2084_PQ");
        (codec, hdr)
    });
    let (codec, hdr) = format.unwrap_or_else(|| ("an unknown codec".into(), false));
    if !playable {
        return Err(Error::Unsupported {
            path: path.to_path_buf(),
            format: if codec.starts_with("an ") || codec.starts_with("‘") {
                codec
            } else {
                format!("{codec} video")
            },
        });
    }
    let (width, height) = upright(natural.width, natural.height, transform);
    let duration = seconds(duration)
        .filter(|d| d.is_finite() && *d > 0.)
        .ok_or_else(|| Error::Unreadable {
            path: path.to_path_buf(),
            detail: "its duration can’t be read.".into(),
        })?;
    if width == 0 || height == 0 {
        return Err(Error::NoVideo(path.to_path_buf()));
    }
    let rotated =
        !(transform.a == 1. && transform.b == 0. && transform.c == 0. && transform.d == 1.);
    Ok((
        VideoInfo {
            duration,
            width,
            height,
            fps: f64::from(fps),
            audio,
            codec,
            hdr,
        },
        rotated,
    ))
}

fn transfer(format: &CMFormatDescription) -> Option<String> {
    // SAFETY: a constant key of a live format description.
    let value = unsafe {
        format.extension(objc2_core_media::kCMFormatDescriptionExtension_TransferFunction)
    }?;
    let value: CFRetained<CFString> = value.downcast().ok()?;
    Some(value.to_string())
}

/// The upright size of a track of `width × height` shown with `transform`.
pub(crate) fn upright(width: f64, height: f64, t: CGAffineTransform) -> (u32, u32) {
    let w = (t.a * width + t.c * height).abs().round();
    let h = (t.b * width + t.d * height).abs().round();
    (w as u32, h as u32)
}

/// A codec's everyday name from its four-character code.
pub(crate) fn codec_name(code: u32) -> String {
    let fourcc: String = code
        .to_be_bytes()
        .iter()
        .map(|b| {
            if b.is_ascii_graphic() || *b == b' ' {
                *b as char
            } else {
                '?'
            }
        })
        .collect();
    match fourcc.as_str() {
        "hvc1" | "hev1" => "HEVC",
        "dvh1" | "dvhe" => "Dolby Vision HEVC",
        "avc1" | "avc3" => "H.264",
        "dva1" | "dvav" => "Dolby Vision H.264",
        "av01" => "AV1",
        "vp09" => "VP9",
        "vp08" => "VP8",
        "apco" => "ProRes 422 Proxy",
        "apcs" => "ProRes 422 LT",
        "apcn" => "ProRes 422",
        "apch" => "ProRes 422 HQ",
        "ap4h" => "ProRes 4444",
        "ap4x" => "ProRes 4444 XQ",
        "aprn" | "aprh" => "ProRes RAW",
        "mp4v" => "MPEG-4",
        "mp2v" | "xdv7" | "xdvc" => "MPEG-2",
        "jpeg" | "mjpa" | "mjpb" => "Motion JPEG",
        "Hap1" | "Hap5" | "HapY" | "HapM" | "HapA" => "HAP",
        "FFV1" => "FFV1",
        "dvc " | "dvcp" | "dv5n" | "dv5p" => "DV",
        _ => return format!("‘{fourcc}’"),
    }
    .into()
}

/// The sentence for an asset that failed to load, from AVFoundation's error.
pub(crate) fn asset_error(path: &Path, error: Option<&NSError>) -> Error {
    let path_buf = path.to_path_buf();
    let Some(error) = error else {
        return Error::Unreadable {
            path: path_buf,
            detail: String::new(),
        };
    };
    let domain = error.domain().to_string();
    let code = error.code();
    match (domain.as_str(), code) {
        ("NSCocoaErrorDomain", 4 | 260) | ("NSPOSIXErrorDomain", 2) => Error::Missing(path_buf),
        ("NSCocoaErrorDomain", 257) | ("NSPOSIXErrorDomain", 1 | 13) => Error::Denied(path_buf),
        // AVErrorFileFormatNotRecognized, AVErrorFailedToParse.
        ("AVFoundationErrorDomain", -11828 | -11829) => Error::Unreadable {
            path: path_buf,
            detail: String::new(),
        },
        // AVErrorDecoderNotFound, AVErrorFormatUnsupported.
        ("AVFoundationErrorDomain", -11833 | -11821) => Error::Unsupported {
            path: path_buf,
            format: "a video format".into(),
        },
        _ => {
            let reason = error
                .localizedFailureReason()
                .map(|r| r.to_string())
                .unwrap_or_else(|| error.localizedDescription().to_string());
            Error::Unreadable {
                path: path_buf,
                detail: reason,
            }
        }
    }
}

/// One player, item and output at `size`, muted, with the clip's range
/// and loop settings.
fn make_av(
    source: &Loaded,
    number: u64,
    size: (u32, u32),
    options: &PlayerOptions,
    shared: &Shared,
) -> Av {
    let mtm = mtm();
    let output = output(size);
    // SAFETY: the control thread makes and keeps the item and player.
    let (item, player) = unsafe {
        let item = AVPlayerItem::initWithAsset(AVPlayerItem::alloc(mtm), &source.asset.0);
        if let Some(composition) = &source.composition {
            item.setVideoComposition(Some(&composition.0));
        }
        item.addOutput(&output);
        // A clip on a local disk needs little read-ahead; several 4K
        // players would otherwise each buffer seconds of decoded frames.
        item.setPreferredForwardBufferDuration(1.);
        let player = AVPlayer::initWithPlayerItem(AVPlayer::alloc(mtm), Some(&item));
        player.setAutomaticallyWaitsToMinimizeStalling(false);
        player.setPreventsDisplaySleepDuringVideoPlayback(false);
        player.setMuted(true);
        (item, player)
    };
    let av = Av {
        number,
        player,
        item,
        output,
        size,
    };
    apply_range(options, shared, &av);
    av
}

/// Makes the clip's player once its asset has loaded.
fn start(id: u64, p: &mut Controlled, to_self: &Sender<Cmd>, pump: &Sender<PumpMsg>) {
    let Some(source) = &p.source else {
        return;
    };
    let size = lod::fit((source.info.width, source.info.height), p.bucket);
    let av = make_av(source, 0, size, &p.options, &p.shared);
    if let Ok(mut outputs) = p.shared.outputs.lock() {
        outputs.current = Some((av.number, Output(av.output.clone())));
    }
    p.av = Some(av);
    apply_audio(p);
    let _ = pump.send(PumpMsg::Attach(id, p.shared.clone()));
    let start = p.options.range.map(|(a, _)| a).filter(|a| *a > 0.);
    if let Some((t, mode)) = p.chase.take() {
        seek(id, p, t, mode, to_self);
    } else if let Some(start) = start {
        seek(id, p, start, Seek::Exact, to_self);
    }
}

fn seek(id: u64, p: &mut Controlled, t: f64, mode: Seek, to_self: &Sender<Cmd>) {
    settle_swap(p);
    let Some(av) = &p.av else {
        p.chase = Some((t, mode));
        return;
    };
    let duration = p.shared.info.get().map_or(f64::MAX, |i| i.duration);
    let t = t.clamp(0., duration);
    p.seeking = true;
    p.shared.seeking.store(true, Ordering::Release);
    p.shared.generation.fetch_add(1, Ordering::AcqRel);
    p.shared.set_time(t);
    let tolerance = tolerance(mode);
    let to_self = to_self.clone();
    let done = RcBlock::new(move |_: Bool| {
        let _ = to_self.send(Cmd::SeekDone(id));
    });
    // SAFETY: the control thread's player; AVFoundation calls the block once.
    unsafe {
        av.player
            .seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                time(t),
                tolerance,
                tolerance,
                &done,
            )
    };
}

fn tolerance(mode: Seek) -> CMTime {
    // SAFETY: constant times.
    unsafe {
        match mode {
            Seek::Exact => objc2_core_media::kCMTimeZero,
            Seek::Fast => objc2_core_media::kCMTimePositiveInfinity,
        }
    }
}

/// Moves the clip to the size its bucket asks for. AVFoundation restarts
/// playback at the next sync frame when an output is added to a playing
/// item (a jump of up to a second, with a stall), so a new size gets a
/// second player: it seeks to a moment just ahead of the playhead, starts
/// there in step with the first (`setRate:time:atHostTime:`), and the pump
/// moves to its frames once one is due by the first player's clock. The
/// first player is released then; its frames play until that moment.
fn resize(id: u64, p: &mut Controlled, to_self: &Sender<Cmd>) {
    let (Some(source), Some(_)) = (&p.source, &p.av) else {
        return;
    };
    let size = lod::fit((source.info.width, source.info.height), p.bucket);
    if p.swap.as_ref().is_some_and(|s| s.av.size == size) {
        return;
    }
    settle_swap(p);
    let (Some(source), Some(av)) = (&p.source, &p.av) else {
        return;
    };
    if av.size == size || p.seeking {
        return;
    }
    let playing = p.shared.playing.load(Ordering::Relaxed);
    if playing && p.rate <= 0. {
        p.resize_later = true;
        return;
    }
    let now = current(av).unwrap_or(0.);
    let target = if playing {
        now + p.lead * f64::from(p.rate)
    } else {
        now
    };
    let loop_out = p.shared.loop_out();
    if playing && loop_out.is_finite() && target >= loop_out - 0.05 {
        p.resize_later = true;
        return;
    }
    p.swaps += 1;
    let number = p.swaps;
    let next = make_av(source, number, size, &p.options, &p.shared);
    let to_self = to_self.clone();
    let done = RcBlock::new(move |finished: Bool| {
        if finished.as_bool() {
            let _ = to_self.send(Cmd::SwapSeeked(id, number));
        }
    });
    let zero = tolerance(Seek::Exact);
    // SAFETY: the control thread's new player; the block runs once.
    unsafe {
        next.player
            .seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                time(target),
                zero,
                zero,
                &done,
            )
    };
    p.resize_later = false;
    p.swap = Some(Swap {
        av: next,
        target,
        started: Instant::now(),
        seeked: false,
        offered: false,
    });
}

fn swap_seeked(
    id: u64,
    p: &mut Controlled,
    number: u64,
    to_self: &Sender<Cmd>,
    pump: &Sender<PumpMsg>,
) {
    if let Some(swap) = &mut p.swap
        && swap.av.number == number
    {
        swap.seeked = true;
        offer_swap(id, p, to_self, pump);
    }
}

/// Starts a swap's player in step with the clip's and offers its output to
/// the pump, once its seek has landed and its player and item are ready
/// (`setRate:time:atHostTime:` does nothing before then; the control loop
/// looks again every few milliseconds).
fn offer_swap(id: u64, p: &mut Controlled, to_self: &Sender<Cmd>, pump: &Sender<PumpMsg>) {
    let (Some(swap), Some(av)) = (&p.swap, &p.av) else {
        return;
    };
    // SAFETY: the control thread's player and item.
    let ready = unsafe {
        swap.av.player.status() == AVPlayerStatus::ReadyToPlay
            && swap.av.item.status() == AVPlayerItemStatus::ReadyToPlay
    };
    if !swap.seeked || swap.offered || !ready {
        return;
    }
    if p.shared.playing.load(Ordering::Relaxed) {
        let now = current(av).unwrap_or(0.);
        let host = crate::host_time();
        let at = host + (swap.target - now) / f64::from(p.rate);
        if at.is_nan() || at <= host + 0.02 {
            // The seek took longer than the lead: try again further ahead.
            p.lead = (p.lead * 2.).min(4.);
            settle_swap(p);
            resize(id, p, to_self);
            return;
        }
        // SAFETY: the new player, ready and paused at the target; a host
        // time in CACurrentMediaTime's clock (the host time clock).
        unsafe {
            swap.av.player.setRate_time_atHostTime(
                p.rate,
                time(swap.target),
                CMTime::with_seconds(at, 1_000_000_000),
            )
        };
    }
    p.shared.wants_frame.store(true, Ordering::Release);
    if let Ok(mut outputs) = p.shared.outputs.lock() {
        outputs.next = Some((swap.av.number, Output(swap.av.output.clone())));
    }
    let _ = pump.send(PumpMsg::Wake);
    if let Some(swap) = &mut p.swap {
        swap.offered = true;
    }
}

/// Whether the pump moved to the swap's player.
fn moved(p: &Controlled) -> bool {
    let Some(swap) = &p.swap else {
        return false;
    };
    p.shared.outputs.lock().is_ok_and(|o| {
        o.current
            .as_ref()
            .is_some_and(|(n, _)| *n == swap.av.number)
    })
}

/// Ends a swap, before anything that changes the clip's player and when
/// the pump moved to it: if the pump moved to the new size, that player
/// becomes the clip's; otherwise the swap is given up.
fn settle_swap(p: &mut Controlled) {
    let Some(swap) = p.swap.take() else {
        return;
    };
    let moved = match p.shared.outputs.lock() {
        Ok(mut outputs) => {
            if outputs
                .next
                .as_ref()
                .is_some_and(|(n, _)| *n == swap.av.number)
            {
                outputs.next = None;
            }
            outputs
                .current
                .as_ref()
                .is_some_and(|(n, _)| *n == swap.av.number)
        }
        Err(_) => false,
    };
    if moved {
        if let Some(old) = p.av.replace(swap.av) {
            teardown(old);
        }
        p.lead = SWAP_LEAD;
        apply_audio(p);
    } else {
        teardown(swap.av);
    }
}

fn play(
    id: u64,
    players: &mut HashMap<u64, Controlled>,
    audio: &mut Option<u64>,
    to_self: &Sender<Cmd>,
) {
    take_audio(id, players, audio);
    let Some(p) = players.get_mut(&id) else {
        return;
    };
    settle_swap(p);
    let Some(av) = &p.av else {
        return;
    };
    // A clip that played to its end starts again from its in point.
    let duration = p.shared.info.get().map_or(f64::MAX, |i| i.duration);
    let (start, end) = p.options.range.unwrap_or((0., duration));
    let now = current(av).unwrap_or(start);
    let frame = 1. / p.shared.info.get().map_or(30., |i| i.fps.max(1.));
    // SAFETY: the control thread's player.
    unsafe { av.player.setRate(p.rate) };
    if now >= end - frame && !p.seeking {
        seek(id, p, start, Seek::Exact, to_self);
    } else {
        resize(id, p, to_self);
    }
}

/// Gives the sound to `id` when it is heard exclusively; the player that
/// had it is silenced until it is played or unmuted again.
fn take_audio(id: u64, players: &mut HashMap<u64, Controlled>, audio: &mut Option<u64>) {
    let exclusive = players
        .get(&id)
        .is_some_and(|p| p.options.exclusive_audio && !p.options.muted);
    if exclusive {
        if let Some(previous) = audio.filter(|a| *a != id)
            && let Some(q) = players.get_mut(&previous)
            && q.options.exclusive_audio
        {
            q.ducked = true;
            apply_audio(q);
        }
        *audio = Some(id);
    }
    if let Some(p) = players.get_mut(&id) {
        p.ducked = false;
        apply_audio(p);
    }
}

fn apply_audio(p: &Controlled) {
    let silent = p.options.muted || p.ducked;
    let has_audio = p.shared.info.get().is_some_and(|i| i.audio);
    p.shared.audible.store(
        has_audio && !silent && p.options.volume > 0.,
        Ordering::Relaxed,
    );
    if let Some(av) = &p.av {
        // SAFETY: the control thread's player.
        unsafe {
            av.player.setMuted(silent);
            av.player.setVolume(p.options.volume);
        }
    }
}

/// Looping clips play on past their out point until the pump sees it and
/// the control thread seeks back (AVFoundation would otherwise stop
/// there); others stop at it.
fn apply_range(options: &PlayerOptions, shared: &Shared, av: &Av) {
    let duration = shared.info.get().map_or(f64::MAX, |i| i.duration);
    let (start, end) = options.range.unwrap_or((0., duration));
    // SAFETY: the control thread's item and player; constant times.
    unsafe {
        let invalid = objc2_core_media::kCMTimeInvalid;
        if options.looping {
            av.item.setForwardPlaybackEndTime(invalid);
            av.player.setActionAtItemEnd(AVPlayerActionAtItemEnd::None);
            shared
                .loop_out
                .store(end.min(duration).to_bits(), Ordering::Relaxed);
        } else {
            av.item
                .setForwardPlaybackEndTime(if end < duration { time(end) } else { invalid });
            av.player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
            shared.loop_out.store(f64::NAN.to_bits(), Ordering::Relaxed);
        }
        av.item
            .setReversePlaybackEndTime(if start > 0. { time(start) } else { invalid });
    }
}

/// Notices a failed item, a clip that doesn't loop reaching its end, a
/// swap that never got going and a resize waiting for its moment.
fn check(id: u64, p: &mut Controlled, to_self: &Sender<Cmd>) {
    let Some(av) = &p.av else {
        return;
    };
    // SAFETY: the control thread's item and player.
    let (status, rate) = unsafe { (av.item.status(), av.player.rate()) };
    if status == AVPlayerItemStatus::Failed {
        // SAFETY: as above.
        let error = unsafe { av.item.error() };
        let failed = matches!(
            *p.shared.status.lock().unwrap_or_else(|e| e.into_inner()),
            Status::Failed(_)
        );
        if !failed {
            p.shared.set_status(Status::Failed(asset_error(
                &p.shared.path,
                error.as_deref(),
            )));
        }
        return;
    }
    if !p.options.looping && rate == 0. && p.shared.playing.load(Ordering::Relaxed) && !p.seeking {
        let duration = p.shared.info.get().map_or(f64::MAX, |i| i.duration);
        let end = p.options.range.map_or(duration, |(_, b)| b.min(duration));
        let frame = 1. / p.shared.info.get().map_or(30., |i| i.fps.max(1.));
        if current(av).is_some_and(|t| t >= end - frame) {
            p.shared.playing.store(false, Ordering::Relaxed);
            p.shared.wake();
        }
    }
    if p.swap
        .as_ref()
        .is_some_and(|s| s.started.elapsed() > Duration::from_secs(4))
    {
        settle_swap(p);
        p.resize_later = true;
    }
    if p.resize_later && p.swap.is_none() && !p.seeking {
        p.resize_later = false;
        resize(id, p, to_self);
    }
}

fn teardown(av: Av) {
    // SAFETY: a player and item of the control thread, released here.
    unsafe {
        av.player.pause();
        av.item.removeOutput(&av.output);
        av.player.replaceCurrentItemWithPlayerItem(None);
    }
}

fn close(mut p: Controlled) {
    if let Some(swap) = p.swap.take() {
        teardown(swap.av);
    }
    if let Some(av) = p.av.take() {
        teardown(av);
    }
}

/// Keeps a frame's decoded buffer and its texture cache entry alive while
/// GPUI samples the texture.
struct FrameLease {
    _texture: CFRetained<CVMetalTexture>,
    _buffer: Retained<CVPixelBuffer>,
}
// SAFETY: CoreVideo buffers are reference counted thread-safely and are
// not touched again, only released.
unsafe impl Send for FrameLease {}
unsafe impl Sync for FrameLease {}

struct TextureCache(CFRetained<CVMetalTextureCache>);

impl TextureCache {
    fn new(device: &metal::DeviceRef) -> Option<Self> {
        use foreign_types::ForeignTypeRef;
        use objc2::runtime::ProtocolObject;
        use objc2_metal::MTLDevice;
        // SAFETY: metal-rs and objc2-metal both wrap the same id<MTLDevice>.
        let device: &ProtocolObject<dyn MTLDevice> = unsafe { &*device.as_ptr().cast() };
        let mut cache: *mut CVMetalTextureCache = std::ptr::null_mut();
        // SAFETY: a live device; the cache comes back retained.
        let status = unsafe {
            CVMetalTextureCache::create(None, None, device, None, NonNull::from(&mut cache))
        };
        let cache = NonNull::new(cache).filter(|_| status == kCVReturnSuccess)?;
        // SAFETY: created above with a +1 retain count.
        Some(Self(unsafe { CFRetained::from_raw(cache) }))
    }

    fn texture(
        &self,
        buffer: &CVPixelBuffer,
    ) -> Option<(metal::Texture, CFRetained<CVMetalTexture>)> {
        use foreign_types::ForeignTypeRef;
        let (w, h) = (
            CVPixelBufferGetWidth(buffer),
            CVPixelBufferGetHeight(buffer),
        );
        let mut out: *mut CVMetalTexture = std::ptr::null_mut();
        // SAFETY: a live BGRA buffer from an output that asked for Metal
        // compatibility; the texture comes back retained.
        let status = unsafe {
            CVMetalTextureCache::create_texture_from_image(
                None,
                &self.0,
                buffer,
                None,
                objc2_metal::MTLPixelFormat::BGRA8Unorm,
                w,
                h,
                0,
                NonNull::from(&mut out),
            )
        };
        let out = NonNull::new(out).filter(|_| status == kCVReturnSuccess)?;
        // SAFETY: created above with a +1 retain count.
        let cv = unsafe { CFRetained::from_raw(out) };
        let texture = CVMetalTextureGetTexture(&cv)?;
        // SAFETY: the same id<MTLTexture>, retained again for metal-rs.
        let texture =
            unsafe { metal::TextureRef::from_ptr(Retained::as_ptr(&texture).cast_mut().cast()) }
                .to_owned();
        Some((texture, cv))
    }

    fn flush(&self) {
        self.0.flush(0);
    }
}

/// One player on the pump thread.
struct Pumped {
    shared: Arc<Shared>,
    /// The time of the last frame published.
    last_time: f64,
    generation: u64,
    /// The control thread was asked to loop and no seek has begun since:
    /// each pass over the out point asks once, however short the range.
    loop_sent: bool,
    waiting_since: Option<Instant>,
    /// The clock last published runs. The pump reads it again until it
    /// stops (a pause or the clip's end reaching the player), so a paused
    /// player's clock stands where its clip stopped.
    running: bool,
}

fn pump_thread(
    device: metal::Device,
    event: metal::Event,
    messages: Receiver<PumpMsg>,
    to_control: Sender<Cmd>,
) {
    let Some(cache) = TextureCache::new(&device) else {
        eprintln!("Storyboard video: CoreVideo could not make a Metal texture cache.");
        return;
    };
    let mut players: HashMap<u64, Pumped> = HashMap::new();
    let mut next_tick = Instant::now();
    let mut flushed = Instant::now();
    loop {
        let active = players.values().any(|p| {
            p.shared.playing.load(Ordering::Relaxed)
                || p.shared.wants_frame.load(Ordering::Relaxed)
                || p.running
        });
        let message = if active {
            let wait = next_tick.saturating_duration_since(Instant::now());
            messages.recv_timeout(wait)
        } else {
            messages.recv_timeout(Duration::from_millis(500))
        };
        match message {
            Ok(message) => {
                match message {
                    PumpMsg::Attach(id, shared) => {
                        players.insert(
                            id,
                            Pumped {
                                shared,
                                last_time: f64::NEG_INFINITY,
                                generation: 0,
                                loop_sent: false,
                                waiting_since: None,
                                running: false,
                            },
                        );
                    }
                    PumpMsg::Detach(id) => {
                        players.remove(&id);
                    }
                    PumpMsg::Wake => {}
                }
                if Instant::now() < next_tick {
                    continue;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        next_tick = Instant::now() + TICK;
        let now = crate::host_time();
        objc2::rc::autoreleasepool(|_| {
            for (id, p) in &mut players {
                pump(*id, p, now, &cache, &event, &to_control);
            }
        });
        if flushed.elapsed() >= FLUSH {
            flushed = Instant::now();
            cache.flush();
        }
    }
}

fn item_time(output: &AVPlayerItemVideoOutput, host: f64) -> Option<CMTime> {
    // SAFETY: a host time in CACurrentMediaTime's clock.
    let t = unsafe { output.itemTimeForHostTime(host) };
    t.flags.contains(CMTimeFlags::Valid).then_some(t)
}

/// The buffer for item time `t` and the time it shows.
fn copy(
    output: &AVPlayerItemVideoOutput,
    t: CMTime,
    fallback: f64,
) -> Option<(Retained<CVPixelBuffer>, f64)> {
    let mut shown = t;
    // SAFETY: a valid item time; the buffer comes back retained.
    let buffer = unsafe { output.copyPixelBufferForItemTime_itemTimeForDisplay(t, &mut shown) }?;
    Some((buffer, seconds(shown).unwrap_or(fallback)))
}

fn pump(
    id: u64,
    p: &mut Pumped,
    now: f64,
    cache: &TextureCache,
    event: &metal::Event,
    to_control: &Sender<Cmd>,
) {
    let shared = &p.shared;
    let generation = shared.generation.load(Ordering::Acquire);
    if generation != p.generation {
        p.generation = generation;
        p.last_time = f64::NEG_INFINITY;
        p.loop_sent = false;
        if let Ok(mut published) = shared.published.lock() {
            published.frames.clear();
        }
    }
    let Some((current, next)) = shared
        .outputs
        .lock()
        .ok()
        .and_then(|o| Some((o.current.clone()?.1, o.next.clone())))
    else {
        return;
    };
    let playing = shared.playing.load(Ordering::Relaxed);
    let idle = !playing && !shared.wants_frame.load(Ordering::Relaxed) && next.is_none();
    if idle && !p.running {
        p.waiting_since = None;
        return;
    }
    if shared.seeking.load(Ordering::Acquire) {
        return;
    }
    let output = &current.0;
    let (Some(item_now), Some(item_later)) = (
        item_time(output, now).and_then(seconds),
        item_time(output, now + 1.).and_then(seconds),
    ) else {
        return;
    };
    let rate = item_later - item_now;
    let clock = Clock {
        host: now,
        item: item_now,
        rate,
    };
    shared.set_time(item_now);
    p.running = rate != 0.;
    if idle && !p.running {
        if let Ok(mut published) = shared.published.lock() {
            published.clock = clock;
        }
        p.waiting_since = None;
        return;
    }
    let loop_out = shared.loop_out();
    let ahead = now + LOOKAHEAD * rate.abs().clamp(1., 4.);
    let mut published_frame = false;
    let mut moved = false;
    if let Some(target) = item_time(output, ahead) {
        let due = seconds(target).unwrap_or(item_now);
        // A new size comes from a second player started in step with this
        // one. The pump moves to it at the first of its frames that is due
        // and follows the last one shown, so none repeats or is skipped; what
        // it offers before then (the frame it waits on, frames its decoder
        // delivers late as it starts) is passed over.
        let switch = next.as_ref().and_then(|(number, next)| {
            if !has_new(&next.0, target) {
                return None;
            }
            let (buffer, time) = copy(&next.0, target, due)?;
            let current = rate == 0. || (time > p.last_time + DUE && time <= due + DUE);
            current.then_some((*number, buffer, time))
        });
        let mut frame = None;
        if let Some((number, buffer, time)) = switch {
            moved = shared.outputs.lock().is_ok_and(|mut o| {
                let still = o.next.as_ref().is_some_and(|(n, _)| *n == number);
                if still {
                    o.current = o.next.take();
                }
                still
            });
            if moved {
                let _ = to_control.send(Cmd::Moved(id));
                frame = Some((buffer, time));
            }
        }
        if frame.is_none() && has_new(output, target) {
            frame = copy(output, target, item_now);
        }
        let past_out = |time: f64| loop_out.is_finite() && rate > 0. && time >= loop_out;
        if let Some((buffer, time)) = frame.filter(|(_, time)| !past_out(*time))
            && let Some((texture, cv)) = cache.texture(&buffer)
        {
            let picture = Picture {
                texture,
                event: event.clone(),
                value: 1,
                lease: Arc::new(FrameLease {
                    _texture: cv,
                    _buffer: buffer,
                }),
            };
            if let Ok(mut published) = shared.published.lock() {
                published.sequence += 1;
                let sequence = published.sequence;
                published
                    .frames
                    .push_back((sequence, Frame { picture, time }));
                while published.frames.len() > RING {
                    published.frames.pop_front();
                }
                published.clock = clock;
            }
            published_frame = true;
            p.last_time = time;
            shared.decoded.fetch_add(1, Ordering::Relaxed);
            let first = shared.first_frame.set(shared.opened.elapsed()).is_ok();
            if first || !playing {
                shared.wake();
            }
        }
    }
    if !published_frame && let Ok(mut published) = shared.published.lock() {
        published.clock = clock;
    }
    let waiting_on_next = next.is_some() && !moved;
    if published_frame && !playing && !waiting_on_next {
        shared.wants_frame.store(false, Ordering::Relaxed);
        p.waiting_since = None;
    } else if !playing {
        let since = *p.waiting_since.get_or_insert_with(Instant::now);
        if since.elapsed() > FRAME_WAIT && !waiting_on_next {
            shared.wants_frame.store(false, Ordering::Relaxed);
            p.waiting_since = None;
        }
    }
    if loop_out.is_finite() && rate > 0. && item_now >= loop_out - 1. / 120. && !p.loop_sent {
        p.loop_sent = true;
        let _ = to_control.send(Cmd::Loop(id));
    }
}

fn has_new(output: &AVPlayerItemVideoOutput, t: CMTime) -> bool {
    // SAFETY: a valid item time.
    unsafe { output.hasNewPixelBufferForItemTime(t) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_give_the_upright_size() {
        let identity = CGAffineTransform {
            a: 1.,
            b: 0.,
            c: 0.,
            d: 1.,
            tx: 0.,
            ty: 0.,
        };
        let quarter = CGAffineTransform {
            a: 0.,
            b: 1.,
            c: -1.,
            d: 0.,
            tx: 2160.,
            ty: 0.,
        };
        assert_eq!(upright(3840., 2160., identity), (3840, 2160));
        assert_eq!(upright(3840., 2160., quarter), (2160, 3840));
    }

    #[test]
    fn codecs_have_everyday_names() {
        let code = |s: &[u8; 4]| u32::from_be_bytes(*s);
        assert_eq!(codec_name(code(b"hvc1")), "HEVC");
        assert_eq!(codec_name(code(b"avc1")), "H.264");
        assert_eq!(codec_name(code(b"apch")), "ProRes 422 HQ");
        assert_eq!(codec_name(code(b"Hap1")), "HAP");
        assert_eq!(codec_name(code(b"zzzz")), "‘zzzz’");
    }

    #[test]
    fn the_clock_runs_from_its_sample() {
        let clock = Clock {
            host: 100.,
            item: 2.,
            rate: 1.,
        };
        assert_eq!(clock.at(100.5), 2.5);
        let paused = Clock { rate: 0., ..clock };
        assert_eq!(paused.at(200.), 2.);
    }
}
