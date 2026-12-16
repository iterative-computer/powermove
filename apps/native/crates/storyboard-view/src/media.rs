//! The pictures the board draws, made by pm-storyboard-media on its own
//! threads: images decoded at the size they are drawn, a clip's poster, the
//! strip of frames hover skimming moves through and the clip's frames as it
//! plays, Quick Look's picture of any other file, and a picture of an HTML
//! page. A paint only takes pictures that have arrived (in constant time,
//! never waiting on a media thread) and keeps drawing the one it has until a
//! sharper one lands; the media's waker redraws the view when one does.
//! Pictures are Metal textures the media own, painted as they are: no copy,
//! and no atlas to free.
use gpui::{NativeTexture, TextureLease};
use pm_storyboard::Id;
use pm_storyboard_media::{
    Error, Media, Picture, Priority, Ticket, Waker,
    cache::DiskCache,
    files::Thumbnail,
    html::{self, Snapshot, Viewport},
    images::Image,
    lod::{self, Lod},
    player::{Player, PlayerOptions, Status},
    stills::{STRIP_FRAMES, STRIP_MAX_BUCKET, Still, Strip},
    youtube::{Runtime, YouTube},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant},
};

pub use pm_storyboard_media::{files::Files, images::Images, stills::Stills};

/// A picture not drawn for this long is let go (the media keep decoded
/// images a while longer, within their budget).
const KEEP: Duration = Duration::from_secs(20);
/// A clip that left the view keeps its player this long, so panning back
/// to it shows its frames at once.
const KEEP_PLAYER: Duration = Duration::from_secs(8);
pub(crate) const MAX_PLAYERS: usize = 8;
/// Skimming strips kept: the clip under the pointer and the last few.
const STRIPS: usize = 4;
/// How long `arrival` waits for a picture to arrive before it lets a board
/// picture look again.
const ARRIVAL_WAIT: Duration = Duration::from_millis(100);
const PICTURE_DECODES: usize = 16;

/// What every board in the process shares: the GPU the pictures are made
/// on, the decoders and their workers, and the yt-dlp YouTube videos are
/// downloaded with.
pub struct Services {
    pub media: Media,
    pub images: Images,
    pub stills: Stills,
    pub files: Files,
    pub youtube: YouTube,
}

static PROFILE: Mutex<Option<PathBuf>> = Mutex::new(None);
static SERVICES: OnceLock<Option<Services>> = OnceLock::new();

/// Where the media keep what lasts between runs: posters, strips and Quick
/// Look's thumbnails in `<profile>/caches/storyboard`, and the yt-dlp
/// YouTube videos come with in `<profile>/runtimes/yt-dlp`. Called once as
/// the app starts, before a board opens; without it nothing is kept.
pub fn configure(profile: &Path) {
    if let Ok(mut p) = PROFILE.lock() {
        *p = Some(profile.to_path_buf());
    }
}

/// The process's media, made the first time a board draws; none on a Mac
/// without Metal.
pub fn services() -> Option<&'static Services> {
    SERVICES
        .get_or_init(|| {
            let device = device()?;
            let media = Media::new(&device);
            let profile = PROFILE.lock().ok().and_then(|p| p.clone());
            let cache = profile
                .as_ref()
                .map(|p| DiskCache::new(p.join("caches").join("storyboard")));
            let runtimes = profile.as_ref().map_or_else(
                || std::env::temp_dir().join("powermove-yt-dlp"),
                |p| p.join("runtimes").join("yt-dlp"),
            );
            let mut youtube = YouTube::new(Runtime::new(runtimes).with_path(cfg!(debug_assertions)));
            if let Some(p) = &profile {
                youtube = youtube.with_cache(p.join("caches").join("yt-dlp"));
            }
            Some(Services {
                images: Images::new(&media),
                stills: Stills::new(&media, cache.clone()),
                files: Files::new(&media, cache),
                youtube,
                media,
            })
        })
        .as_ref()
}

/// The GPU GPUI draws with: the built-in one on a Mac with two, as its
/// renderer chooses.
fn device() -> Option<metal::Device> {
    metal::Device::all()
        .into_iter()
        .min_by_key(|d| (d.is_removable(), !d.is_low_power()))
        .or_else(metal::Device::system_default)
}

/// Keeps a picture's pixels alive while GPUI draws them.
struct Lease(#[allow(dead_code)] pm_storyboard_media::Lease);

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MediaLease")
    }
}

impl TextureLease for Lease {
    fn gpu_completed(&self, _succeeded: bool) {}
}

/// `picture` as the texture GPUI paints, sharing its pixels.
pub fn texture(picture: &Picture) -> Option<Arc<NativeTexture>> {
    NativeTexture::new(
        picture.texture.clone(),
        picture.event.clone(),
        picture.value,
        Arc::new(Lease(picture.lease.clone())),
    )
    .ok()
}

/// A picture ready to paint.
#[derive(Clone)]
pub struct Shown {
    pub texture: Arc<NativeTexture>,
    /// Pixels.
    pub size: (u32, u32),
    /// Finder's icon for a file rather than a picture of what is in it.
    pub icon: bool,
}

impl Shown {
    fn of(picture: &Picture, icon: bool) -> Option<Self> {
        Some(Self {
            texture: texture(picture)?,
            size: picture.size(),
            icon,
        })
    }

    /// Width over height.
    pub fn aspect(&self) -> f32 {
        self.size.0 as f32 / self.size.1.max(1) as f32
    }
}

/// What an element's picture at rest shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// An image file.
    Image(PathBuf),
    /// A clip's frame at a time (seconds): its poster.
    Poster(PathBuf, f64),
    /// Quick Look's picture of any other file, or its icon.
    File(PathBuf),
    /// An HTML page laid out at its viewport (CSS pixels).
    Page(PathBuf, (u32, u32)),
}

impl Source {
    pub fn path(&self) -> &Path {
        match self {
            Source::Image(p) | Source::Poster(p, _) | Source::File(p) | Source::Page(p, _) => p,
        }
    }

    fn picture_key(&self, bucket: u32) -> SlotKey {
        let kind = match self {
            Source::Image(_) => DecodeKind::Image,
            Source::Poster(_, time) => DecodeKind::Poster(time.to_bits()),
            Source::File(_) => DecodeKind::File,
            Source::Page(_, viewport) => DecodeKind::Page(*viewport),
        };
        SlotKey::Picture { path: self.path().to_path_buf(), kind, bucket }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum DecodeKind {
    Image,
    Poster(u64),
    File,
    Page((u32, u32)),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum SlotKey {
    Element(Id),
    Picture { path: PathBuf, kind: DecodeKind, bucket: u32 },
}

#[derive(Default)]
struct Offscreen {
    keys: HashMap<Id, SlotKey>,
    pending: usize,
}

/// A picture on its way.
enum Coming {
    Image(Ticket<pm_storyboard_media::Result<Image>>),
    Still(Ticket<pm_storyboard_media::Result<Still>>),
    File(Ticket<pm_storyboard_media::Result<Thumbnail>>),
    Page(Ticket<pm_storyboard_media::Result<Snapshot>>),
}

impl Coming {
    /// The picture, if it has arrived (and whether it is a file's icon).
    fn take(&self) -> Option<pm_storyboard_media::Result<(Picture, bool)>> {
        match self {
            Coming::Image(t) => t.try_take().map(|r| r.map(|i| (i.picture, false))),
            Coming::Still(t) => t.try_take().map(|r| r.map(|s| (s.picture, false))),
            Coming::File(t) => t.try_take().map(|r| r.map(|t| (t.picture, t.icon))),
            Coming::Page(t) => t.try_take().map(|r| r.map(|s| (s.picture, false))),
        }
    }
}

/// Asks the media for `source` at `bucket`.
fn ask(services: &Services, source: &Source, bucket: u32, waker: Waker) -> Option<Coming> {
    let drawn = f64::from(bucket);
    let waker = Some(waker);
    Some(match source {
        Source::Image(path) => Coming::Image(services.images.request(path, drawn, Priority::Visible, waker)),
        Source::Poster(path, time) => {
            Coming::Still(services.stills.poster(path, *time, drawn, Priority::Visible, waker))
        }
        Source::File(path) => Coming::File(services.files.thumbnail(path, drawn, Priority::Visible, waker)),
        Source::Page(path, (w, h)) => {
            let mtm = objc2::MainThreadMarker::new()?;
            let scale = (drawn / f64::from((*w).max(*h).max(1))).clamp(0.25, 2.);
            let viewport = Viewport { width: *w, height: *h, scale };
            Coming::Page(html::snapshot(mtm, &services.media, path, viewport, waker))
        }
    })
}

/// One element's picture at rest: the one shown, and a sharper one on its
/// way.
struct Slot {
    source: Source,
    lod: Lod,
    shown: Option<(u32, Shown)>,
    coming: Option<(u32, Coming)>,
    /// The bucket a request failed at, and why.
    failed: Option<(u32, Error)>,
    used: Instant,
}

impl Slot {
    fn new(source: Source) -> Self {
        Self {
            source,
            lod: Lod::default(),
            shown: None,
            coming: None,
            failed: None,
            used: Instant::now(),
        }
    }

    /// Takes the picture on its way, if it has arrived.
    fn land(&mut self) {
        let Some((bucket, coming)) = &self.coming else { return };
        let Some(result) = coming.take() else { return };
        let bucket = *bucket;
        self.coming = None;
        match result {
            Ok((picture, icon)) => match Shown::of(&picture, icon) {
                Some(shown) => {
                    self.shown = Some((bucket, shown));
                    self.failed = None;
                }
                None => self.failed = Some((bucket, Error::Other("This picture can’t be drawn.".into()))),
            },
            Err(e) => self.failed = Some((bucket, e)),
        }
    }
}

/// A clip playing inline, or paused on a frame.
struct Play {
    player: Player,
    path: PathBuf,
    range: Option<(f64, f64)>,
    heard: bool,
    frame: Option<Shown>,
    used: Instant,
}

struct Resting {
    path: PathBuf,
    frame: Option<Shown>,
    failed: Option<Error>,
    used: Instant,
}

/// A clip's skimming strip, at the largest bucket asked for so far.
struct StripSlot {
    strip: Option<(u32, Strip)>,
    textures: Vec<Option<Arc<NativeTexture>>>,
    coming: Option<(u32, Ticket<pm_storyboard_media::Result<Strip>>)>,
    failed: bool,
    used: Instant,
}

/// `error` in the few words a tile has room for: the file's name and what
/// is wrong, without the folder it was in.
pub fn briefly(error: &Error) -> String {
    let name = |path: &Path| path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    match error {
        Error::Missing(path) => format!("“{}” has been moved or deleted.", name(path)),
        Error::Denied(path) => format!("Powermove can’t read “{}”.", name(path)),
        Error::Unreadable { path, .. } => format!("“{}” can’t be opened.", name(path)),
        Error::Unsupported { format, .. } => format!("This Mac can’t play {format}."),
        Error::NoVideo(path) => format!("“{}” has no video in it.", name(path)),
        Error::Cancelled => String::new(),
        Error::Network(_) => "The download failed.".into(),
        Error::Video(sentence) | Error::Other(sentence) => sentence.clone(),
    }
}

/// Bumped whenever a picture arrives for any board, so `arrival` can wait
/// for one.
static ARRIVED: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

fn arrived() {
    if let Ok(mut n) = ARRIVED.0.lock() {
        *n = n.wrapping_add(1);
    }
    ARRIVED.1.notify_all();
}

/// Waits (off the main thread) until a picture arrives for any board, at
/// most a tenth of a second: for board pictures, which paint again until
/// every picture they show is in (`Painted::decode`).
pub fn arrival() {
    if let Ok(n) = ARRIVED.0.lock() {
        let start = *n;
        let _ = ARRIVED.1.wait_timeout_while(n, ARRIVAL_WAIT, |n| *n == start);
    }
}

/// The pictures one view draws: each element's picture at rest, the clips
/// playing in it and the strips being skimmed.
pub struct MediaCache {
    services: Option<&'static Services>,
    waker: Waker,
    slots: HashMap<SlotKey, Slot>,
    offscreen: Option<Offscreen>,
    players: HashMap<Id, Play>,
    resting: HashMap<Id, Resting>,
    strips: HashMap<PathBuf, StripSlot>,
    /// Strips made ahead of a first skim, written to the disk cache.
    prefetching: Vec<Ticket<pm_storyboard_media::Result<Strip>>>,
    prefetched: std::collections::HashSet<PathBuf>,
    /// Pictures the last paint asked for that have not arrived.
    waiting: Vec<(PathBuf, u32)>,
}

impl MediaCache {
    /// Pictures on the process's media; none without a GPU (`device`).
    pub fn new(device: Option<&metal::Device>) -> Self {
        Self {
            services: device.and_then(|_| services()),
            waker: Arc::new(arrived),
            slots: HashMap::new(),
            offscreen: None,
            players: HashMap::new(),
            resting: HashMap::new(),
            strips: HashMap::new(),
            prefetching: Vec::new(),
            prefetched: Default::default(),
            waiting: Vec::new(),
        }
    }

    pub(crate) fn for_pictures(device: Option<&metal::Device>) -> Self {
        Self { offscreen: Some(Offscreen::default()), ..Self::new(device) }
    }

    /// Calls `wake` (on a media thread) whenever a picture this view asked
    /// for arrives or a clip needs drawing; it must return at once.
    pub fn set_waker(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.waker = Arc::new(move || {
            arrived();
            wake();
        });
    }

    pub fn services(&self) -> Option<&'static Services> {
        self.services
    }

    /// The picture of `source` for element `id`, drawn `drawn` device
    /// pixels on its long edge: the sharpest that has arrived, while one at
    /// the size it is drawn is on its way.
    pub fn still(&mut self, id: Id, source: &Source, drawn: f64) -> Option<Shown> {
        let services = self.services?;
        let (key, bucket) = match self.offscreen.as_mut() {
            Some(offscreen) => {
                let bucket = lod::bucket(drawn);
                let key = source.picture_key(bucket);
                offscreen.keys.insert(id, key.clone());
                (key, Some(bucket))
            }
            None => (SlotKey::Element(id), None),
        };
        let slot = self.slots.entry(key).or_insert_with(|| Slot::new(source.clone()));
        if bucket.is_none() && slot.source != *source {
            *slot = Slot::new(source.clone());
        }
        slot.used = Instant::now();
        let pending = slot.coming.is_some();
        slot.land();
        let want = bucket.unwrap_or_else(|| {
            slot.lod.update(drawn);
            slot.lod.bucket().unwrap_or(lod::MIN_BUCKET)
        });
        let have = slot.shown.as_ref().map(|s| s.0);
        let asked = slot.coming.as_ref().map(|c| c.0);
        let failed = slot.failed.as_ref().is_some_and(|f| f.0 == want);
        if have != Some(want) && asked != Some(want) && !failed {
            if self.offscreen.as_ref().is_none_or(|offscreen| offscreen.pending < PICTURE_DECODES) {
                slot.coming = ask(services, source, want, self.waker.clone()).map(|c| (want, c));
                slot.land();
            } else {
                self.waiting.push((source.path().to_path_buf(), want));
            }
        }
        if slot.shown.is_none()
            && let Source::Image(path) = source
            && let Some(image) = services.images.cached(path, drawn)
        {
            slot.shown = Shown::of(&image.picture, false).map(|s| (image.bucket, s));
        }
        if let Some((bucket, _)) = &slot.coming {
            self.waiting.push((source.path().to_path_buf(), *bucket));
        }
        if let Some(offscreen) = self.offscreen.as_mut() {
            offscreen.pending = offscreen.pending + usize::from(slot.coming.is_some()) - usize::from(pending);
        }
        slot.shown.as_ref().map(|s| s.1.clone())
    }

    fn slot(&self, id: Id) -> Option<&Slot> {
        match &self.offscreen {
            Some(offscreen) => self.slots.get(offscreen.keys.get(&id)?),
            None => self.slots.get(&SlotKey::Element(id)),
        }
    }

    /// Why element `id`'s picture couldn't be made, while none is shown,
    /// in a few words for its tile.
    pub fn failure(&self, id: Id) -> Option<String> {
        self.with_failure(id, briefly)
    }

    /// The symbol for why element `id`'s picture couldn't be made, while
    /// none is shown: a file gone missing, one Powermove may not read, or
    /// any other trouble.
    pub fn failure_symbol(&self, id: Id) -> Option<&'static str> {
        self.with_failure(id, |e| match e {
            Error::Missing(_) => "questionmark.folder",
            Error::Denied(_) => "lock",
            _ => "exclamationmark.triangle",
        })
    }

    /// What `say` makes of why element `id`'s picture couldn't be made,
    /// while none is shown.
    fn with_failure<T>(&self, id: Id, say: impl Fn(&Error) -> T) -> Option<T> {
        if let Some(e) = self.play_failure(id) {
            return Some(say(&e));
        }
        let slot = self.slot(id)?;
        slot.shown.is_none().then(|| slot.failed.as_ref().map(|f| say(&f.1))).flatten()
    }

    /// Whether footage `id` was found not to play (its tile says why).
    pub fn cannot_play(&self, id: Id) -> bool {
        self.play_failure(id).is_some()
    }

    fn play_failure(&self, id: Id) -> Option<Error> {
        match self.players.get(&id).map(|p| p.player.status()) {
            Some(Status::Failed(error)) => Some(error),
            _ => self.resting.get(&id)?.failed.clone(),
        }
    }

    /// Whether element `id`'s picture is still on its way, with none shown.
    pub fn loading(&self, id: Id) -> bool {
        self.slot(id).is_some_and(|s| s.shown.is_none() && s.coming.is_some())
    }

    /// Pictures the last paint asked for that have not arrived: their files
    /// and buckets.
    pub fn take_waiting(&mut self) -> Vec<(PathBuf, u32)> {
        std::mem::take(&mut self.waiting)
    }

    /// Footage `id`'s newest frame due at host time `at`, or its last still.
    pub fn frame(&mut self, id: Id, path: &Path, at: f64) -> Option<Shown> {
        if let Some(play) = self.players.get_mut(&id)
            && play.path == path
        {
            if let Some(frame) = play.player.poll(at)
                && let Some(shown) = Shown::of(&frame.picture, false)
            {
                play.frame = Some(shown);
            }
            return play.frame.clone();
        }
        let rest = self.resting.get_mut(&id)?;
        if rest.path != path {
            return None;
        }
        rest.used = Instant::now();
        rest.frame.clone()
    }

    /// Whether a clip playing has a new frame due at host time `at`.
    pub fn frame_due(&self, at: f64) -> bool {
        self.players.values().any(|p| p.player.is_playing() && p.player.frame_due(at))
    }

    /// Plays footage `id` from `path` (opening it the first time): within
    /// `range`, looping, at the size it is drawn, heard or silent.
    pub fn play(&mut self, id: Id, path: &Path, range: Option<(f64, f64)>, drawn: f64, heard: bool) {
        let Some(services) = self.services else { return };
        if let Some(play) = self.players.get_mut(&id)
            && play.path == path
        {
            play.used = Instant::now();
            if play.range != range {
                play.player.set_range(range);
                play.range = range;
            }
            if play.heard != heard {
                play.player.set_muted(!heard);
                play.heard = heard;
            }
            play.player.set_size(drawn);
            if !play.player.is_playing() && !matches!(play.player.status(), Status::Failed(_)) {
                play.player.play();
            }
            return;
        }
        self.follow(id, path);
        if self.players.len() >= MAX_PLAYERS {
            let paused = self.players.iter()
                .filter(|(_, p)| !p.player.is_playing() || matches!(p.player.status(), Status::Failed(_)))
                .min_by_key(|(_, p)| p.used)
                .map(|(&id, _)| id);
            let Some(paused) = paused else { return };
            self.retire(paused);
        }
        let options = PlayerOptions {
            autoplay: true,
            muted: !heard,
            volume: 1.,
            looping: true,
            exclusive_audio: true,
            range,
            drawn,
        };
        let player = Player::open(&services.media, path, options);
        player.set_waker(Some(self.waker.clone()));
        let frame = self.resting.remove(&id).and_then(|rest| rest.frame);
        let play = Play {
            player,
            path: path.to_path_buf(),
            range,
            heard,
            frame,
            used: Instant::now(),
        };
        self.players.insert(id, play);
    }

    /// Pauses footage `id` on the frame it shows.
    pub fn pause(&mut self, id: Id) {
        if let Some(play) = self.players.get_mut(&id)
            && play.player.is_playing()
        {
            play.used = Instant::now();
            play.player.pause();
        }
    }

    fn retire(&mut self, id: Id) {
        let Some(play) = self.players.remove(&id) else { return };
        let failed = match play.player.status() {
            Status::Failed(error) => Some(error),
            _ => None,
        };
        if play.frame.is_some() || failed.is_some() {
            self.resting.insert(id, Resting {
                path: play.path,
                frame: play.frame,
                failed,
                used: Instant::now(),
            });
            let frames = self.resting.iter().filter(|(_, rest)| rest.frame.is_some());
            if frames.clone().count() > MAX_PLAYERS
                && let Some((&oldest, _)) = frames.min_by_key(|(_, rest)| rest.used)
            {
                let rest = self.resting.get_mut(&oldest).unwrap();
                rest.frame = None;
                if rest.failed.is_none() {
                    self.resting.remove(&oldest);
                }
            }
        }
    }

    pub fn is_playing(&self, id: Id) -> bool {
        self.players.get(&id).is_some_and(|p| p.player.is_playing())
    }

    /// Whether footage `id`'s sound is heard now.
    pub fn is_audible(&self, id: Id) -> bool {
        self.players.get(&id).is_some_and(|p| p.player.is_playing() && p.player.is_audible())
    }

    /// Whether footage `id` has sound to hear, once its player has read it.
    pub fn has_sound(&self, id: Id) -> bool {
        self.players.get(&id).and_then(|p| p.player.info()).is_some_and(|i| i.audio)
    }

    /// Where footage `id` stands (seconds) and its length, once known.
    pub fn progress(&self, id: Id) -> Option<(f64, f64)> {
        let play = self.players.get(&id)?;
        Some((play.player.time(), play.player.info()?.duration))
    }

    /// The frame of the clip at `path` `fraction` of the way through, from
    /// the strip hover skimming moves through, drawn `drawn` device pixels
    /// on its long edge. The strip is asked for the first time the clip is
    /// skimmed; until it arrives there is none.
    pub fn skim(&mut self, path: &Path, fraction: f64, drawn: f64) -> Option<Shown> {
        let services = self.services?;
        let want = lod::bucket(drawn).min(STRIP_MAX_BUCKET);
        let slot = self.strips.entry(path.to_path_buf()).or_insert_with(|| StripSlot {
            strip: None,
            textures: Vec::new(),
            coming: None,
            failed: false,
            used: Instant::now(),
        });
        slot.used = Instant::now();
        if let Some((bucket, coming)) = &slot.coming
            && let Some(result) = coming.try_take()
        {
            let bucket = *bucket;
            slot.coming = None;
            match result {
                Ok(strip) if !strip.frames.is_empty() => {
                    slot.textures = vec![None; strip.frames.len()];
                    slot.strip = Some((bucket, strip));
                }
                _ => slot.failed = true,
            }
        }
        let have = slot.strip.as_ref().map_or(0, |s| s.0);
        if have < want && slot.coming.is_none() && !slot.failed {
            let ticket = services.stills.strip(
                path,
                STRIP_FRAMES,
                f64::from(want),
                Priority::Now,
                Some(self.waker.clone()),
            );
            slot.coming = Some((want, ticket));
        }
        let (_, strip) = slot.strip.as_ref()?;
        let n = strip.frames.len();
        let index = ((fraction.clamp(0., 1.) * n as f64) as usize).min(n - 1);
        let still = &strip.frames[index];
        if slot.textures[index].is_none() {
            slot.textures[index] = texture(&still.picture);
        }
        Some(Shown {
            texture: slot.textures[index].clone()?,
            size: still.picture.size(),
            icon: false,
        })
    }

    /// Makes the skimming strip of the clip at `path` ahead of its first
    /// skim, while nothing more urgent waits, into the disk cache (once a
    /// session per clip).
    pub fn prefetch_strip(&mut self, path: &Path, drawn: f64) {
        let Some(services) = self.services else { return };
        if self.prefetched.contains(path) || self.strips.contains_key(path) {
            return;
        }
        self.prefetched.insert(path.to_path_buf());
        let want = lod::bucket(drawn).min(STRIP_MAX_BUCKET);
        self.prefetching
            .push(services.stills.strip(path, STRIP_FRAMES, f64::from(want), Priority::Prefetch, None));
    }

    /// Lets go of what has not been drawn for a while: pictures, players of
    /// clips that left the view, strips past the last few skimmed.
    pub fn sweep(&mut self) {
        let now = Instant::now();
        self.slots.retain(|_, s| now.duration_since(s.used) < KEEP);
        if let Some(offscreen) = self.offscreen.as_mut() {
            offscreen.keys.clear();
            offscreen.pending = 0;
            for slot in self.slots.values_mut() {
                slot.land();
                offscreen.pending += usize::from(slot.coming.is_some());
            }
        }
        self.resting.retain(|_, s| now.duration_since(s.used) < KEEP);
        let stale: Vec<_> = self.players.iter()
            .filter(|(_, p)| now.duration_since(p.used) >= KEEP_PLAYER)
            .map(|(&id, _)| id)
            .collect();
        for id in stale {
            self.retire(id);
        }
        self.prefetching.retain(|t| !t.is_ready());
        if self.strips.len() > STRIPS {
            let mut used: Vec<Instant> = self.strips.values().map(|s| s.used).collect();
            used.sort_unstable_by(|a, b| b.cmp(a));
            let oldest_kept = used[STRIPS - 1];
            self.strips.retain(|_, s| s.used >= oldest_kept);
        }
        self.strips.retain(|_, s| now.duration_since(s.used) < KEEP);
    }

    /// Element `id` shows the file at `path` now (a file found again, or an
    /// undo of that): a player of another file lets go, so the next paint
    /// plays this one.
    pub fn follow(&mut self, id: Id, path: &Path) {
        if self.players.get(&id).is_some_and(|p| p.path != path) {
            self.players.remove(&id);
        }
        if self.resting.get(&id).is_some_and(|p| p.path != path) {
            self.resting.remove(&id);
        }
    }

    /// Forgets element `id` at once (it left the board): its picture, and
    /// its player and sound.
    pub fn forget(&mut self, id: Id) {
        self.slots.remove(&SlotKey::Element(id));
        self.players.remove(&id);
        self.resting.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_pictures_share_a_decode_only_at_the_same_source_and_size() {
        let Some(device) = device() else { return };
        let mut cache = MediaCache::for_pictures(Some(&device));
        let first = Source::Image(PathBuf::from("/no-such-storyboard-picture-a.png"));
        let next = Source::Image(PathBuf::from("/no-such-storyboard-picture-b.png"));
        let id = Id::random();
        cache.still(id, &first, 256.);
        cache.still(id, &next, 256.);
        cache.still(id, &first, 512.);
        cache.still(Id::random(), &first, 256.);

        assert_eq!(cache.slots.len(), 3);
        assert!(cache.slots.contains_key(&first.picture_key(256)));
        assert!(cache.slots.contains_key(&next.picture_key(256)));
        assert!(cache.slots.contains_key(&first.picture_key(512)));
    }

    #[test]
    fn playing_another_clip_evicts_a_paused_player_without_exceeding_the_budget() {
        let Some(device) = device() else { return };
        let mut cache = MediaCache::new(Some(&device));
        let path = Path::new("/no-such-storyboard-video.mov");
        let ids: Vec<_> = (0..=MAX_PLAYERS).map(|_| Id::random()).collect();
        for &id in &ids[..MAX_PLAYERS] {
            cache.play(id, path, None, 256., false);
        }
        let paused = ids[0];
        cache.pause(paused);
        cache.players.get_mut(&paused).unwrap().used -= Duration::from_secs(1);
        let used = cache.players[&paused].used;
        cache.frame(paused, path, pm_storyboard_media::host_time());
        assert_eq!(cache.players[&paused].used, used);

        cache.play(ids[MAX_PLAYERS], path, None, 256., false);
        assert_eq!(cache.players.len(), MAX_PLAYERS);
        assert!(cache.players.contains_key(&ids[MAX_PLAYERS]));
        assert!(!cache.players.contains_key(&paused));
    }
}
