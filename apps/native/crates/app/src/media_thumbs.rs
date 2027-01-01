//! The Project panel's grid thumbnails (docs/native/design/panels/
//! media-browser.md §2): a video's poster frame (v1.2.0's time: a tenth in,
//! at most half a second), a still's picture, the first frame of an image
//! sequence on a stack, an audio file's waveform. Made off the main thread,
//! two at a time, at thumbnail size, and kept under the profile
//! (`caches/media-thumbnails/<digest>.png`, the digest naming the file's
//! path, length and modification, see [`make`]), so a project opens with them
//! drawn.
//!
//! The panel never sees a path: an asset's runtime state carries an opaque
//! key (`thumb/<digest>`) that only the view layer resolves ([`resolve`]).
use gpui::{App, ImageSource, ImgResourceLoader, RenderImage, Window};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, OnceLock},
};

/// Thumbnail width in pixels: twice the narrowest column (`thumbnail_min`).
const WIDTH: u32 = 320;
const HEIGHT: u32 = WIDTH * 9 / 16;
/// The picture a cached file is made with: a change of recipe makes them again.
const RECIPE: &str = "powermove media thumbnail 2";
/// At most this many made at once.
const AT_ONCE: usize = 2;

/// Asset → its poster's key, for views that draw an asset's pictures
/// outside the Project panel (the timeline's filmstrips).
fn posters() -> &'static Mutex<HashMap<String, String>> {
    static POSTERS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    POSTERS.get_or_init(Default::default)
}
/// `asset`'s poster key (`thumb/…`), once its poster is made.
pub fn poster_key(asset: &str) -> Option<String> {
    posters().lock().ok()?.get(asset).cloned()
}
/// The `n`th filmstrip frame (0–7) of `asset`'s video, once made.
pub fn filmstrip_frame(asset: &str, n: usize) -> Option<PathBuf> {
    let key = posters().lock().ok()?.get(asset).cloned()?;
    resolve(&format!("{key}/f{}", n.min(STRIP_FRAMES - 1)))
}

fn registry() -> &'static Mutex<HashMap<String, PathBuf>> {
    static KEYS: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    KEYS.get_or_init(Default::default)
}

/// The keys of an export's pictures, each in place of the one before.
pub const EXPORT_PREVIEW: &str = "export-preview/";
/// A picture whose file is replaced again and again (the frame an export last
/// wrote): the one before stays in view until the next can be drawn, and a
/// picture on its way is waited for, however many come after it.
#[derive(Default)]
pub struct Latest {
    shown: Option<(PathBuf, Arc<RenderImage>)>,
    awaited: Option<PathBuf>,
}
impl Latest {
    /// What to draw now that `path` is the newest (`None`: its file is gone
    /// and the next not yet named). `load` asks for a file's picture (`None`:
    /// not yet), `drop` lets go of one no longer drawn.
    fn next<E>(
        &mut self,
        path: Option<&Path>,
        mut load: impl FnMut(&Path) -> Option<Result<Arc<RenderImage>, E>>,
        mut drop: impl FnMut(&Path, Option<Arc<RenderImage>>),
    ) -> Option<Arc<RenderImage>> {
        // The one that was awaited, then the newest.
        for _ in 0..2 {
            let new = path.filter(|path| self.shown.as_ref().is_none_or(|shown| shown.0 != *path));
            let Some(file) = self.awaited.clone().or_else(|| new.map(Path::to_owned)) else { break };
            self.awaited = Some(file.clone());
            let Some(loaded) = load(&file) else { break };
            self.awaited = None;
            let Ok(image) = loaded else {
                drop(&file, None);
                break;
            };
            if let Some((file, image)) = self.shown.replace((file, image)) {
                drop(&file, Some(image));
            }
        }
        self.shown.as_ref().map(|shown| shown.1.clone())
    }
    /// The picture of `key`, or the last one while it loads.
    pub fn source(this: &Rc<RefCell<Self>>, key: &str) -> ImageSource {
        let path = resolve(key);
        let this = this.clone();
        ImageSource::Custom(Arc::new(move |window: &mut Window, cx: &mut App| {
            let mut gone = Vec::new();
            let image = this.borrow_mut().next(
                path.as_deref(),
                |file| window.use_asset::<ImgResourceLoader>(&file.to_owned().into(), cx),
                |file, image| gone.push((file.to_owned(), image)),
            );
            for (file, image) in gone {
                cx.remove_asset::<ImgResourceLoader>(&file.into());
                if let Some(image) = image {
                    cx.drop_image(image, Some(window));
                }
            }
            image.map(Ok)
        }))
    }
    /// Its export is over: the next one doesn't begin with its picture.
    pub fn end(&mut self, window: &mut Window, cx: &mut App) {
        if let Some((file, image)) = std::mem::take(self).shown {
            cx.remove_asset::<ImgResourceLoader>(&file.into());
            cx.drop_image(image, Some(window));
        }
    }
}

fn agent_cache_root() -> &'static Mutex<Option<PathBuf>> {
    static ROOT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    ROOT.get_or_init(Default::default)
}
/// Configured by the controller without touching disk; writes happen on the file worker.
pub fn set_agent_cache(path: PathBuf) {
    if let Ok(mut root) = agent_cache_root().lock() {
        *root = Some(path);
    }
}
pub fn agent_cache() -> Option<PathBuf> {
    if let Some(root) = agent_cache_root().lock().ok()?.clone() {
        return Some(root);
    }
    // Headless/unit tests have no controller or user profile.
    static TEMP: OnceLock<Option<tempfile::TempDir>> = OnceLock::new();
    Some(
        TEMP.get_or_init(|| tempfile::tempdir().ok())
            .as_ref()?
            .path()
            .to_owned(),
    )
}
fn agent_cached_file(root: &Path, key: &str) -> Option<PathBuf> {
    let digest = key.strip_prefix("agent-thumb/")?;
    (digest.len() == 32 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| root.join(format!("{digest}.png")))
}
/// An attachment's preview keeps its media's shape inside a square this many
/// pixels a side.
const PREVIEW_EDGE: u32 = 480;

/// What a preview was made from, for how it is drawn.
#[derive(Clone, Copy, PartialEq)]
pub enum PreviewOf {
    Picture,
    Video,
    Audio,
}
/// A preview in the attachment cache: its key, file and size in pixels.
pub struct Preview {
    pub key: String,
    pub file: PathBuf,
    pub width: u32,
    pub height: u32,
}

/// Reply posters use the same cache as composer attachments, off the UI thread.
pub(crate) fn reply_preview(path: &Path, video: bool) -> serde_json::Value {
    use serde_json::{Value, json};
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Value::Null;
    }
    let Ok(path) = crate::platform::media_document(path) else {
        return Value::Null;
    };
    let ffmpeg = video.then(crate::pro_media::ffmpeg).flatten();
    let mut facts = Value::Null;
    if let Some((_, probe)) = &ffmpeg
        && let Some((width, height)) = reply_dimensions(&path, probe)
    {
        facts = json!({"width":width,"height":height});
    }
    let of = if video { PreviewOf::Video } else { PreviewOf::Picture };
    if let Some(preview) = make_attachment(&path, of, ffmpeg.as_ref().map(|(p, _)| p.as_path())) {
        register(&preview.key, preview.file);
        facts["thumbnail"] = preview.key.into();
    }
    facts
}

// Read just the stream header. Opening a reply shouldn't index entire movies.
fn reply_dimensions(path: &Path, probe: &Path) -> Option<(u64, u64)> {
    let out = std::process::Command::new(probe)
        .args(["-v", "error", "-protocol_whitelist", "file", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=width,height:stream_side_data=rotation", "-of", "json"])
        .arg(path)
        .output()
        .ok()?;
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let stream = &info["streams"][0];
    let w = stream["width"].as_u64()?;
    let h = stream["height"].as_u64()?;
    let rotation = stream["side_data_list"].as_array()
        .and_then(|data| data.iter().find_map(|d| d["rotation"].as_i64()))
        .unwrap_or_default();
    Some(if rotation % 180 != 0 { (h, w) } else { (w, h) })
}

#[cfg(target_os = "linux")]
mod pdf;

pub fn make_attachment(path: &Path, of: PreviewOf, ffmpeg: Option<&Path>) -> Option<Preview> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(target_os = "linux")]
    if of == PreviewOf::Picture && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
        return pdf::preview(path, &meta);
    }
    let mut hash = blake3::Hasher::new_derive_key("powermove attachment preview 2");
    hash.update(path.as_os_str().as_encoded_bytes());
    hash.update(&meta.len().to_le_bytes());
    hash.update(
        &meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .to_le_bytes(),
    );
    let key = format!("agent-thumb/{}", &hash.finalize().to_hex()[..32]);
    cached_preview(key, || match of {
        PreviewOf::Video => video_preview(path, ffmpeg?),
        PreviewOf::Audio => audio_preview(path),
        PreviewOf::Picture => {
            if let Some((w, h, rgba)) = svg_rgba(path, PREVIEW_EDGE) {
                return image::RgbaImage::from_raw(w as u32, h as u32, rgba);
            }
            let (w, h, rgba) = preview_rgba(path, PREVIEW_EDGE)?;
            image::RgbaImage::from_raw(w as u32, h as u32, rgba)
        }
    })
}

/// The preview kept under `key`, or `make`'s picture kept there now.
fn cached_preview(key: String, make: impl FnOnce() -> Option<image::RgbaImage>) -> Option<Preview> {
    let root = agent_cache()?;
    let file = agent_cached_file(&root, &key)?;
    let (width, height) = match image::image_dimensions(&file) {
        Ok(size) => size,
        Err(_) => {
            let picture = make()?;
            std::fs::create_dir_all(&root).ok()?;
            let staged = tempfile::NamedTempFile::new_in(&root).ok()?;
            write_png_sized(staged.path(), &picture, picture.width(), picture.height())?;
            staged.persist(&file).ok()?;
            picture.dimensions()
        }
    };
    Some(Preview { key, file, width, height })
}

/// The most telling of a video's first frames: many open on black.
fn video_preview(path: &Path, ffmpeg: &Path) -> Option<image::RgbaImage> {
    let out = std::process::Command::new(ffmpeg)
        .args(["-v", "error", "-nostdin", "-protocol_whitelist", "file", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "thumbnail=24,scale={PREVIEW_EDGE}:{PREVIEW_EDGE}:force_original_aspect_ratio=decrease"
        ))
        .args(["-c:v", "png", "-f", "image2pipe", "pipe:1"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?.to_rgba8())
}

/// A sound's waveform, mirrored about its middle, on nothing.
fn audio_preview(path: &Path) -> Option<image::RgbaImage> {
    const BARS: usize = 48;
    const PITCH: u32 = 8;
    const BAR: u32 = 5;
    const TALL: u32 = 96;
    let (envelope, _) = pm_audio::waveform::clip_envelope(
        path,
        &[None],
        pm_media::clip::ClipTiming::Presentation,
        100.,
    )
    .ok()?;
    if envelope.is_empty() {
        return None;
    }
    let ink = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()).colors.success;
    let ink = image::Rgba([(ink >> 16) as u8, (ink >> 8) as u8, ink as u8, 255]);
    let level = |bar: usize| {
        let from = bar * envelope.len() / BARS;
        let to = ((bar + 1) * envelope.len() / BARS).clamp(from + 1, envelope.len().max(from + 1));
        let part = &envelope[from.min(envelope.len() - 1)..to.min(envelope.len())];
        part.iter().sum::<f32>() / part.len().max(1) as f32
    };
    // Against its own loudest bar: a quiet recording still shows its shape.
    let loudest = (0..BARS).map(level).fold(0.01, f32::max);
    let mut picture = image::RgbaImage::new(BARS as u32 * PITCH - (PITCH - BAR), TALL);
    for bar in 0..BARS {
        let height = ((level(bar) / loudest * TALL as f32) as u32).clamp(BAR, TALL);
        let top = (TALL - height) / 2;
        for y in top..top + height {
            for x in 0..BAR {
                picture.put_pixel(bar as u32 * PITCH + x, y, ink);
            }
        }
    }
    Some(picture)
}

/// A picture the host made elsewhere (Settings' project poster) under `key`.
pub fn register(key: &str, path: PathBuf) {
    if let Ok(mut keys) = registry().lock() {
        keys.insert(key.to_owned(), path);
    }
}
/// Digests [`make`] was asked for in this run, whose files cleanup keeps: they
/// are made again only when a project opens, and the timeline remembers a
/// missing frame.
fn used() -> &'static Mutex<HashSet<String>> {
    static USED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    USED.get_or_init(Default::default)
}
/// Whether `path` is a file of a media thumbnail this run made, found made or
/// is making now.
pub(crate) fn in_use(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str()?.get(..32))
        .is_some_and(|digest| used().lock().is_ok_and(|used| used.contains(digest)))
}
/// Forgets `path`'s thumbnail was used, as a restart does.
#[cfg(test)]
pub(crate) fn let_go(path: &Path) {
    let digest = &path.file_name().unwrap().to_str().unwrap()[..32];
    used().lock().unwrap().remove(digest);
}
pub fn resolve(key: &str) -> Option<PathBuf> {
    if let Some(raw_path) = key.strip_prefix("local-image:") {
        return resolve_local_image(raw_path);
    }
    registry().lock().ok()?.get(key).cloned().or_else(|| {
        let root = agent_cache_root().lock().ok()?.clone()?;
        agent_cached_file(&root, key)
    })
}

/// Resolves an inline markdown image path for the Agent panel (`local-image:<path>`),
/// allowing only existing image files inside the Powermove profile or temp directories.
fn resolve_local_image(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)?;
    if !matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    ) {
        return None;
    }
    let canonical = std::fs::canonicalize(&path).ok()?;
    if !canonical.is_file() {
        return None;
    }
    let mut allowed_roots = Vec::new();
    if let Some(cache) = agent_cache_root().lock().ok().and_then(|g| g.clone()) {
        if let Ok(c) = std::fs::canonicalize(&cache) {
            allowed_roots.push(c);
        }
        // `agent_cache` is typically `<profile>/caches/agent-attachments`; walk up to `<profile>`.
        if let Some(profile) = cache.parent().and_then(Path::parent)
            && let Ok(c) = std::fs::canonicalize(profile)
        {
            allowed_roots.push(c);
        }
    }
    if let Ok(tmp) = std::fs::canonicalize(std::env::temp_dir()) {
        allowed_roots.push(tmp);
    }
    if allowed_roots.iter().any(|root| canonical.starts_with(root)) {
        Some(canonical)
    } else {
        None
    }
}
/// Drops a key [`register`] made (its picture is gone).
pub fn forget(key: &str) {
    if let Ok(mut keys) = registry().lock() {
        keys.remove(key);
    }
}

/// What a thumbnail is made from.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub asset: String,
    /// `video`, `image` or `audio` (an image sequence is a `video` whose
    /// file is its manifest).
    pub kind: String,
    pub path: PathBuf,
    /// Seconds of a video's poster frame.
    pub at: Option<f64>,
}

#[derive(Default)]
pub struct Thumbs {
    /// Asset → key of its made thumbnail.
    ready: HashMap<String, String>,
    /// Assets asked for, made or not (a failure is not retried this run).
    asked: HashSet<String>,
    queue: VecDeque<Item>,
    running: usize,
    /// A republish is due for thumbnails made since the last one.
    flush_due: bool,
    inputs: Option<(u64, u64, u64, usize)>,
    /// Bumped when a project opens: thumbnails finishing for the last one
    /// are dropped (asset ids are per project).
    generation: u64,
    /// The grid is shown somewhere: thumbnails are worth making.
    pub on: bool,
}

impl Thumbs {
    /// The key of `asset`'s thumbnail, once made.
    pub fn key(&self, asset: &str) -> Option<String> {
        self.ready.get(asset).cloned()
    }
    /// Queues the items not asked for yet; returns whether any were.
    pub fn want(&mut self, items: impl IntoIterator<Item = Item>) -> bool {
        let before = self.queue.len();
        for item in items {
            if self.asked.insert(item.asset.clone()) {
                self.queue.push_back(item);
            }
        }
        self.queue.len() > before
    }
    /// The next items to make (within [`AT_ONCE`]).
    pub fn start(&mut self) -> Vec<Item> {
        let mut out = vec![];
        while self.running < AT_ONCE
            && let Some(item) = self.queue.pop_front()
        {
            self.running += 1;
            out.push(item);
        }
        out
    }
    /// Development builds' review route: what this is doing.
    #[cfg(debug_assertions)]
    pub fn report(&self) -> String {
        format!(
            "on={} asked={} ready={} queued={} running={} generation={}",
            self.on,
            self.asked.len(),
            self.ready.len(),
            self.queue.len(),
            self.running,
            self.generation
        )
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Another project opened: forget this one's assets.
    pub fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            on: self.on,
            ..Self::default()
        };
    }
    /// A made (or failed) thumbnail, asked for in `generation`.
    pub fn done(&mut self, generation: u64, asset: String, made: Option<(String, PathBuf)>) {
        if generation != self.generation {
            return;
        }
        self.running = self.running.saturating_sub(1);
        if let Some((key, path)) = made {
            if let Ok(mut keys) = registry().lock() {
                keys.insert(key.clone(), path);
            }
            if let Ok(mut posters) = posters().lock() {
                posters.insert(asset.clone(), key.clone());
            }
            self.ready.insert(asset, key);
        }
    }
}

/// Whether `path` is a media-cache object (beside the thumbnails' `dir`),
/// named by its bytes: its modification says only when it was last used or
/// extracted (`media::resolve`). Not so for an image sequence's manifest,
/// which stays the same when its frames are rendered again.
fn content_named(dir: &Path, path: &Path) -> bool {
    path.parent() == Some(dir.with_file_name(crate::media::OBJECTS).as_path())
        && matches!(pm_media::image::sequence::Manifest::read(path), Ok(None))
}

/// Makes `item`'s thumbnail under `dir` (or finds it made): its key and file.
/// The key follows the file's path, length and modification; a
/// [`content_named`] file's path and length say it all.
pub fn make(dir: &Path, item: &Item, ffmpeg: Option<&Path>) -> Option<(String, PathBuf)> {
    let meta = std::fs::metadata(&item.path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let mut hash = blake3::Hasher::new_derive_key(RECIPE);
    hash.update(item.path.as_os_str().as_encoded_bytes());
    hash.update(&meta.len().to_le_bytes());
    if !content_named(dir, &item.path) {
        hash.update(&modified.to_le_bytes());
    }
    hash.update(item.kind.as_bytes());
    let digest = hash.finalize().to_hex()[..32].to_owned();
    // Before looking for its files, so cleanup can't remove what is found.
    if let Ok(mut used) = used().lock() {
        used.insert(digest.clone());
    }
    let file = dir.join(format!("{digest}.png"));
    let key = format!("thumb/{digest}");
    // A video's filmstrip beside its poster (`thumb/<digest>/strip`, and
    // its frames `thumb/<digest>/f0`…`f7`), for browsers that show clips as
    // filmstrips or skim them. Best-effort: the poster never waits on it.
    if item.kind == "video" {
        filmstrip(dir, &digest, &item.path, ffmpeg);
    }
    if file.is_file() {
        return Some((key, file));
    }
    std::fs::create_dir_all(dir).ok()?;
    let staged = dir.join(format!(".{digest}.{}.png", std::process::id()));
    let rgba = match item.kind.as_str() {
        "audio" => waveform(&item.path)?,
        _ => match pm_media::image::sequence::Manifest::read(&item.path) {
            Ok(Some(sequence)) => {
                let first = (sequence.first..=sequence.last)
                    .map(|n| sequence.file(n))
                    .find(|f| f.is_file())?;
                stacked(&still(&first, ffmpeg)?)
            }
            _ if item.kind == "video" => frame(&item.path, item.at.unwrap_or(0.), ffmpeg)?,
            _ => still(&item.path, ffmpeg)?,
        },
    };
    write_png(&staged, &rgba)?;
    std::fs::rename(&staged, &file).ok()?;
    Some((key, file))
}

/// Frames in a filmstrip, and each frame's size.
const STRIP_FRAMES: usize = 8;
const STRIP_W: usize = 160;
const STRIP_H: usize = 90;

/// Makes (or finds) a video's filmstrip and its frames under `dir` and
/// registers their keys.
fn filmstrip(dir: &Path, digest: &str, path: &Path, ffmpeg: Option<&Path>) -> Option<()> {
    let strip = dir.join(format!("{digest}-strip.png"));
    let frame_file = |n: usize| dir.join(format!("{digest}-f{n}.png"));
    let made = strip.is_file() && (0..STRIP_FRAMES).all(|n| frame_file(n).is_file());
    if !made {
        std::fs::create_dir_all(dir).ok()?;
        let duration = pm_media::probe::probe(path)
            .ok()?
            .probe
            .duration()
            .filter(|d| *d > 0.)?;
        let out = std::process::Command::new(ffmpeg?)
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-vf"])
            .arg(format!(
                "fps={STRIP_FRAMES}/{duration:.3},scale={STRIP_W}:{STRIP_H}:force_original_aspect_ratio=increase,crop={STRIP_W}:{STRIP_H},tile={STRIP_FRAMES}x1"
            ))
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .output()
            .ok()?;
        let (w, h) = (STRIP_W * STRIP_FRAMES, STRIP_H);
        if !out.status.success() || out.stdout.len() != w * h * 4 {
            return None;
        }
        let rgba = out.stdout;
        write_png_sized(&strip, &rgba, w as u32, h as u32)?;
        for n in 0..STRIP_FRAMES {
            let mut frame = vec![0u8; STRIP_W * STRIP_H * 4];
            for y in 0..STRIP_H {
                let from = (y * w + n * STRIP_W) * 4;
                frame[y * STRIP_W * 4..(y + 1) * STRIP_W * 4]
                    .copy_from_slice(&rgba[from..from + STRIP_W * 4]);
            }
            write_png_sized(&frame_file(n), &frame, STRIP_W as u32, STRIP_H as u32)?;
        }
    }
    register(&format!("thumb/{digest}/strip"), strip);
    for n in 0..STRIP_FRAMES {
        register(&format!("thumb/{digest}/f{n}"), frame_file(n));
    }
    // Skim frames: a frame for every quarter second (at most 240), for
    // views that skim a clip (an extension's browser or timeline).
    let _ = skim_frames(dir, digest, path, ffmpeg);
    Some(())
}

const SKIM_W: usize = 320;
const SKIM_H: usize = 180;
const SKIM_MOST: usize = 240;
/// Poster key → (frames, seconds they span).
fn skims() -> &'static Mutex<HashMap<String, (usize, f64)>> {
    static SKIMS: OnceLock<Mutex<HashMap<String, (usize, f64)>>> = OnceLock::new();
    SKIMS.get_or_init(Default::default)
}
/// The key of the skim frame nearest `seconds` into the media behind
/// `poster` (`thumb/<digest>`), once its skim frames are made.
pub fn skim_key(poster: &str, seconds: f64) -> Option<String> {
    let (count, duration) = *skims().lock().ok()?.get(poster)?;
    if count == 0 || !seconds.is_finite() {
        return None;
    }
    let n = ((seconds.max(0.) / duration.max(1e-6)) * count as f64).floor() as usize;
    Some(format!("{poster}/s{}", n.min(count - 1)))
}
/// The skim frame `fraction` (0–1) of the way through the media.
pub fn skim_key_along(poster: &str, fraction: f64) -> Option<String> {
    let (_, duration) = *skims().lock().ok()?.get(poster)?;
    skim_key(poster, fraction.clamp(0., 1.) * duration)
}
fn skim_frames(dir: &Path, digest: &str, path: &Path, ffmpeg: Option<&Path>) -> Option<()> {
    let duration = pm_media::probe::probe(path).ok()?.probe.duration().filter(|d| *d > 0.)?;
    let count = ((duration * 4.).ceil() as usize).clamp(8, SKIM_MOST);
    let file = |n: usize| dir.join(format!("{digest}-s{n}.png"));
    let made = (0..count).all(|n| file(n).is_file());
    if !made {
        let out = std::process::Command::new(ffmpeg?)
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-vf"])
            .arg(format!(
                "fps={count}/{duration:.3},scale={SKIM_W}:{SKIM_H}:force_original_aspect_ratio=increase,crop={SKIM_W}:{SKIM_H}"
            ))
            .args(["-frames:v", &count.to_string(), "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .output()
            .ok()?;
        let size = SKIM_W * SKIM_H * 4;
        if !out.status.success() || out.stdout.len() < size {
            return None;
        }
        let got = (out.stdout.len() / size).min(count);
        for n in 0..count {
            // A short decode repeats its last frame to the end.
            let at = n.min(got - 1) * size;
            write_png_sized(&file(n), &out.stdout[at..at + size], SKIM_W as u32, SKIM_H as u32)?;
        }
    }
    let poster = format!("thumb/{digest}");
    for n in 0..count {
        register(&format!("{poster}/s{n}"), file(n));
    }
    skims().lock().ok()?.insert(poster, (count, duration));
    Some(())
}

/// RGBA8 at [`WIDTH`]×[`HEIGHT`].
type Picture = Vec<u8>;

/// A picture filling the frame, cropped about its centre: v1.2.0's tile
/// (`object-fit: cover`), so every card is a full 16:9 picture.
fn fitted(width: usize, height: usize, rgba: &[u8]) -> Picture {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let scale = (w as f64 / width as f64).max(h as f64 / height as f64);
    let (ox, oy) = (
        (width as f64 * scale - w as f64) / 2.,
        (height as f64 * scale - h as f64) / 2.,
    );
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let sy = ((y as f64 + oy + 0.5) / scale) as usize;
        for x in 0..w {
            let sx = ((x as f64 + ox + 0.5) / scale) as usize;
            let s = (sy.min(height - 1) * width + sx.min(width - 1)) * 4;
            out[(y * w + x) * 4..][..4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    out
}

/// Rasterizes an SVG still scaled so its longest side fits within `max_edge`,
/// returning straight RGBA8 pixels for thumbnail fitting.
fn svg_rgba(path: &Path, max_edge: u32) -> Option<(usize, usize, Vec<u8>)> {
    let mut head = [0u8; 4096];
    let n = {
        use std::io::Read;
        std::fs::File::open(path).ok()?.read(&mut head).ok()?
    };
    if pm_media::image::sniff(&head[..n]) != pm_media::image::ImageFormat::Svg {
        return None;
    }
    let doc = pm_media::image::svg::SvgDocument::open(path).ok()?;
    let (sw, sh) = doc.size();
    if !sw.is_finite() || !sh.is_finite() || sw <= 0. || sh <= 0. {
        return None;
    }
    let scale = f64::from(max_edge) / sw.max(sh);
    let w = (sw * scale).round().clamp(1., f64::from(max_edge)) as u32;
    let h = (sh * scale).round().clamp(1., f64::from(max_edge)) as u32;
    let pool = pm_media::pool::FramePool::new(0);
    let still = doc.render(w, h, &pool).ok()?;
    let unit = pm_media::image::rgba_unit(&still.frame).ok()?;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for px in unit.chunks_exact(4) {
        let a = px[3].clamp(0., 1.);
        let unpremul = |c: f32| {
            let v = if a > 0. && a < 1. { c / a } else { c };
            (v.clamp(0., 1.) * 255.).round() as u8
        };
        rgba.push(unpremul(px[0]));
        rgba.push(unpremul(px[1]));
        rgba.push(unpremul(px[2]));
        rgba.push((a * 255.).round() as u8);
    }
    Some((w as usize, h as usize, rgba))
}

/// A still through resvg (SVG), ImageIO's thumbnail reader (every format the
/// app reads there), else FFmpeg (DPX).
fn still(path: &Path, ffmpeg: Option<&Path>) -> Option<Picture> {
    if let Some((w, h, rgba)) = svg_rgba(path, WIDTH) {
        return Some(fitted(w, h, &rgba));
    }
    match preview_rgba(path, WIDTH) {
        Some((w, h, rgba)) => Some(fitted(w, h, &rgba)),
        None => frame(path, 0., ffmpeg),
    }
}

/// A still as RGBA8 pixels, no longer than `edge` on a side.
#[cfg(target_os = "macos")]
fn preview_rgba(path: &Path, edge: u32) -> Option<(usize, usize, Vec<u8>)> {
    let pool = pm_media::pool::FramePool::new(0);
    let still = pm_media::image::imageio::read_preview(path, &pool, edge).ok()?;
    let unit = pm_media::image::rgba_unit(&still.frame).ok()?;
    let rgba = unit.iter().map(|v| (v.clamp(0., 1.) * 255.).round() as u8).collect();
    Some((still.frame.format.width, still.frame.format.height, rgba))
}

/// The most a still may take while it is read whole for its preview.
#[cfg(not(target_os = "macos"))]
const WHOLE_MOST: usize = 1 << 30;

/// A still as RGBA8 pixels, no longer than `edge` on a side: no reader here
/// makes a small one, so it is read whole and each pixel is the mean of those
/// it stands for.
#[cfg(not(target_os = "macos"))]
fn preview_rgba(path: &Path, edge: u32) -> Option<(usize, usize, Vec<u8>)> {
    use pm_media::frame::Layout;
    use pm_protocol::color::{AlphaMode, Transfer};
    if pm_media::image::imageio::decoded_bytes_estimate(path).ok()? > WHOLE_MOST {
        return None;
    }
    let pool = pm_media::pool::FramePool::new(0);
    let still = pm_media::image::read(path, &pool).ok()?;
    if still.frame.format.layout != Layout::Rgba {
        return None;
    }
    let (w, h) = (still.frame.format.width, still.frame.format.height);
    let unit = pm_media::image::rgba_unit(&still.frame).ok()?;
    let straight = matches!(still.color.alpha, AlphaMode::Straight);
    let linear = matches!(still.color.transfer, Transfer::Linear);
    let scale = (f64::from(edge) / w.max(h) as f64).min(1.);
    let small = |n: usize| ((n as f64 * scale).round() as usize).max(1);
    let (sw, sh) = (small(w), small(h));
    let mut rgba = Vec::with_capacity(sw * sh * 4);
    for y in 0..sh {
        for x in 0..sw {
            let (mut sum, mut shown, mut count) = ([0f32; 3], 0f32, 0f32);
            for row in y * h / sh..((y + 1) * h / sh).max(y * h / sh + 1) {
                for column in x * w / sw..((x + 1) * w / sw).max(x * w / sw + 1) {
                    let p = &unit[(row * w + column) * 4..][..4];
                    let part = if straight { p[3] } else { 1. };
                    (0..3).for_each(|c| sum[c] += p[c] * part);
                    (shown, count) = (shown + p[3], count + 1.);
                }
            }
            let over = if straight { shown } else { count };
            for c in sum {
                let v = if over > 0. { c / over } else { 0. };
                let v = match v {
                    v if !linear => v,
                    v if v <= 0.003_130_8 => v * 12.92,
                    v => 1.055 * v.powf(1. / 2.4) - 0.055,
                };
                rgba.push((v.clamp(0., 1.) * 255.).round() as u8);
            }
            rgba.push((shown / count * 255.).round() as u8);
        }
    }
    Some((sw, sh, rgba))
}

/// A frame through FFmpeg, scaled to fit.
fn frame(path: &Path, at: f64, ffmpeg: Option<&Path>) -> Option<Picture> {
    let out = std::process::Command::new(ffmpeg?)
        .args(["-v", "error", "-ss", &format!("{at:.3}"), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease"
        ))
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    // The scaled size from the byte count and the aspect FFmpeg kept.
    let pixels = out.stdout.len() / 4;
    let probe = pm_media::probe::probe(path).ok()?;
    let video = probe.probe.video.as_ref()?;
    let aspect = video.width as f64 / video.height.max(1) as f64;
    let w = ((pixels as f64 * aspect).sqrt().round() as usize).max(1);
    let h = pixels / w;
    (w * h == pixels).then(|| fitted(w, h, &out.stdout))
}

/// The first frame with two edges of the frames behind it (a sequence).
fn stacked(picture: &Picture) -> Picture {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let mut out = vec![0u8; w * h * 4];
    // Behind: two plates, each offset up and right by 4 px.
    for (offset, shade) in [(8usize, 70u8), (4, 110)] {
        for y in 0..h - offset {
            for x in offset..w {
                let d = (y * w + x) * 4;
                out[d..d + 4].copy_from_slice(&[shade, shade, shade, 255]);
            }
        }
    }
    let (fw, fh) = (w - 8, h - 8);
    let shrunk = fitted_into(picture, fw, fh);
    for y in 0..fh {
        for x in 0..fw {
            let s = (y * fw + x) * 4;
            if shrunk[s + 3] == 0 {
                continue;
            }
            let d = ((y + 8) * w + x) * 4;
            out[d..d + 4].copy_from_slice(&shrunk[s..s + 4]);
        }
    }
    out
}

/// [`WIDTH`]×[`HEIGHT`] RGBA scaled to `w`×`h`.
fn fitted_into(picture: &Picture, w: usize, h: usize) -> Picture {
    let (pw, ph) = (WIDTH as usize, HEIGHT as usize);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let s = ((y * ph / h) * pw + x * pw / w) * 4;
            out[(y * w + x) * 4..][..4].copy_from_slice(&picture[s..s + 4]);
        }
    }
    out
}

/// An audio file's waveform as v1.2.0's tile draws it: a wall of bars
/// rising from the foot of the green ground, each the mean of the envelope
/// under it (a maximum over many peaks reads as a solid block for music),
/// leaving the top clear for the duration badge.
fn waveform(path: &Path) -> Option<Picture> {
    let (envelope, _) = pm_audio::waveform::clip_envelope(
        path,
        &[None],
        pm_media::clip::ClipTiming::Presentation,
        100.,
    )
    .ok()?;
    if envelope.is_empty() {
        return None;
    }
    let tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
    let ground = tokens.colors.labels.green;
    let bar = tokens.colors.success;
    let rgb = |c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8];
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let [gr, gg, gb] = rgb(ground);
    let mut out: Vec<u8> = [gr, gg, gb, 255].repeat(w * h);
    let [br, bg, bb] = rgb(bar);
    let blend = |g: u8, b: u8| ((g as f32) * 0.1 + (b as f32) * 0.9).round() as u8;
    let ink = [blend(gr, br), blend(gg, bg), blend(gb, bb), 255];
    // v1.2.0: 120 bars over the tile's width, 26 pt clear at the top of a
    // 16:9 tile (≈ 23 %) and 3 pt at the foot; each bar 3–98 % of that band.
    const BARS: usize = 120;
    let (top, foot) = (
        (h as f32 * 0.23).round() as usize,
        (h as f32 * 0.03).round() as usize,
    );
    let band = (h - top - foot) as f32;
    // Levels are absolute (0–1), as v1.2.0's peaks: a quiet file stays low.
    for bar in 0..BARS {
        let from = bar * envelope.len() / BARS;
        let to = ((bar + 1) * envelope.len() / BARS)
            .max(from + 1)
            .min(envelope.len());
        let mean = envelope[from..to].iter().sum::<f32>() / (to - from) as f32;
        let height = ((mean.clamp(0.03, 0.98) * band).round() as usize).max(1);
        let (x0, x1) = (
            bar * w / BARS,
            ((bar + 1) * w / BARS).max(bar * w / BARS + 1),
        );
        for y in h - foot - height..h - foot {
            for x in x0..x1.min(w) {
                out[(y * w + x) * 4..][..4].copy_from_slice(&ink);
            }
        }
    }
    Some(out)
}

fn write_png(path: &Path, rgba: &[u8]) -> Option<()> {
    write_png_sized(path, rgba, WIDTH, HEIGHT)
}

fn write_png_sized(path: &Path, rgba: &[u8], width: u32, height: u32) -> Option<()> {
    let file = std::fs::File::create(path).ok()?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(rgba).ok()?;
    writer.finish().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An export writes its next picture before the last can be drawn: one
    /// stays in view all the while, and each that leaves is let go of.
    #[test]
    fn a_picture_stays_until_the_next_can_be_drawn() {
        let image = || Arc::new(RenderImage::new(Vec::<image::Frame>::new()));
        let pictures: HashMap<PathBuf, _> = ["1", "2", "3"].map(|n| (PathBuf::from(n), image())).into();
        let gone = RefCell::new(Vec::new());
        let mut latest = Latest::default();
        let mut next = |path: Option<&str>, ready: &[&str]| {
            let image = latest.next(
                path.map(Path::new),
                |file| ready.iter().any(|r| Path::new(r) == file).then(|| pictures.get(file).cloned().ok_or(())),
                |file, _| gone.borrow_mut().push(file.to_owned()),
            )?;
            pictures.iter().find(|p| Arc::ptr_eq(p.1, &image)).map(|p| p.0.to_str().unwrap().to_owned())
        };
        let shown = |n: &str| Some(n.to_owned());
        assert_eq!(next(Some("1"), &[]), None);
        assert_eq!(next(Some("1"), &["1"]), shown("1"));
        assert_eq!(next(None, &[]), shown("1"), "its file is gone, the next not named");
        assert_eq!(next(Some("2"), &[]), shown("1"), "the next is on its way");
        assert_eq!(next(Some("3"), &[]), shown("1"), "and still waited for");
        assert_eq!(next(Some("3"), &["2"]), shown("2"));
        assert_eq!(next(Some("3"), &["2", "3"]), shown("3"));
        assert_eq!(next(Some("unreadable"), &["unreadable"]), shown("3"));
        assert_eq!(*gone.borrow(), ["1", "2", "unreadable"].map(PathBuf::from));
    }

    /// A still, a sequence and an audio file get a thumbnail at thumbnail
    /// size under the cache; a second ask finds the same file; the panel's
    /// key resolves to it only through the registry.
    /// A video gets its filmstrip and its frames beside its poster, under
    /// keys the poster's names: `thumb/<digest>/strip` and `…/f0`–`f7`.
    #[test]
    fn a_video_gets_a_filmstrip_and_its_frames() {
        let ffmpeg = std::path::Path::new("/opt/homebrew/bin/ffmpeg");
        if !ffmpeg.is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("bars.mp4");
        let made = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=10", "-t", "2", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        let item = Item {
            asset: "v".into(),
            kind: "video".into(),
            path: clip,
            at: Some(0.1),
        };
        let (key, _) = make(&dir.path().join("thumbs"), &item, Some(ffmpeg)).unwrap();
        let strip = resolve(&format!("{key}/strip")).expect("a filmstrip");
        let decoded =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&strip).unwrap()))
                .read_info()
                .unwrap();
        assert_eq!(
            (decoded.info().width, decoded.info().height),
            ((STRIP_W * STRIP_FRAMES) as u32, STRIP_H as u32)
        );
        for n in 0..STRIP_FRAMES {
            assert!(resolve(&format!("{key}/f{n}")).is_some_and(|f| f.is_file()));
        }
    }

    #[test]
    fn reply_video_has_a_poster_and_display_dimensions() {
        let Some((ffmpeg, _)) = crate::pro_media::ffmpeg() else { return };
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("01 - First take.mp4");
        assert!(std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=180x320:r=10", "-t", "0.2"])
            .arg(&clip)
            .status()
            .unwrap()
            .success());
        let file = reply_preview(&clip, true);
        assert_eq!(file["width"], 180);
        assert_eq!(file["height"], 320);
        assert!(resolve(file["thumbnail"].as_str().unwrap()).unwrap().is_file());
    }

    #[test]
    fn media_get_a_cached_thumbnail_of_their_kind() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("thumbs");
        let png_file = |path: &Path, w: u32, h: u32, rgb: [u8; 3]| {
            let file = std::fs::File::create(path).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            e.write_header()
                .unwrap()
                .write_image_data(&rgb.repeat((w * h) as usize))
                .unwrap();
        };
        let still = dir.path().join("plate.png");
        png_file(&still, 64, 64, [200, 40, 40]);
        let item = Item {
            asset: "a".into(),
            kind: "image".into(),
            path: still.clone(),
            at: None,
        };
        let (key, file) = make(&cache, &item, None).unwrap();
        // Opaque: no part of the file's path.
        assert!(key.starts_with("thumb/") && !key.contains("plate"));
        let decoded =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&file).unwrap()))
                .read_info()
                .unwrap();
        assert_eq!(
            (decoded.info().width, decoded.info().height),
            (WIDTH, HEIGHT)
        );
        assert_eq!(
            make(&cache, &item, None).unwrap(),
            (key.clone(), file.clone())
        );
        let mut thumbs = Thumbs::default();
        assert!(thumbs.want([item.clone()]));
        assert!(!thumbs.want([item.clone()]), "asked once");
        assert_eq!(thumbs.start().len(), 1);
        thumbs.done(
            thumbs.generation(),
            "a".into(),
            Some((key.clone(), file.clone())),
        );
        assert_eq!(thumbs.key("a"), Some(key.clone()));
        assert_eq!(resolve(&key), Some(file.clone()));
        // Another project opened: what finishes for the last one is dropped.
        thumbs.reset();
        assert!(
            thumbs.want([item.clone()]),
            "asked again in the new project"
        );
        assert_eq!(thumbs.start().len(), 1);
        thumbs.done(
            thumbs.generation() - 1,
            "a".into(),
            Some((key.clone(), file.clone())),
        );
        assert_eq!(thumbs.key("a"), None);
        // Audio: a waveform.
        let wav = dir.path().join("tone.wav");
        let samples: Vec<u8> = (0..8000)
            .flat_map(|i| (((i as f32 * 0.1).sin() * 12000.) as i16).to_le_bytes())
            .collect();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + samples.len() as u32).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend([1, 0, 1, 0]);
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend([2, 0, 16, 0]);
        bytes.extend(b"data");
        bytes.extend((samples.len() as u32).to_le_bytes());
        bytes.extend(samples);
        std::fs::write(&wav, bytes).unwrap();
        let audio = Item {
            asset: "b".into(),
            kind: "audio".into(),
            path: wav,
            at: None,
        };
        assert!(make(&cache, &audio, None).is_some(), "a waveform");
        // A file that is not media gets none.
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, b"x").unwrap();
        let none = Item {
            asset: "c".into(),
            kind: "image".into(),
            path: notes,
            at: None,
        };
        assert!(make(&cache, &none, None).is_none());
    }

    /// A project's embedded media, resolved into the cache as opening it does.
    fn open(cache: &Path, bytes: &[u8]) -> PathBuf {
        use pm_kernel::project_io::{MediaEntry, MediaSource, MediaTable};
        let project = pm_model::json::parse(
            r##"{"id":"p","name":"Synthetic","compId":"c","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000","assets":{"a":{"name":"a.png","kind":"image"}},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        let mut media = MediaTable::default();
        media.insert(MediaEntry {
            id: "a".into(),
            media_type: "image/png".into(),
            revision: "1".into(),
            source: MediaSource::Memory(bytes.into()),
        });
        let snapshot = pm_kernel::DocumentStore::new_untitled(project).snapshot();
        let resolved = crate::media::for_session(&snapshot, &media, None, cache).unwrap();
        resolved.catalog.originals["a"].clone()
    }
    fn modify(path: &Path, seconds: u64) {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        let file = std::fs::File::options().append(true).open(path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(at).set_accessed(at)).unwrap();
    }
    fn image(path: &Path) -> Item {
        Item {
            asset: "a".into(),
            kind: "image".into(),
            path: path.to_owned(),
            at: None,
        }
    }

    #[test]
    fn opening_a_project_again_finds_its_cached_medias_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let cache = crate::media::cache_root(dir.path());
        let thumbs = cache.join("media-thumbnails");
        let red = crate::comment_attach::encode_png(2, 2, &[200, 40, 40, 255].repeat(4)).unwrap();
        let object = open(&cache, &red);
        modify(&object, 1_000);
        let first = make(&thumbs, &image(&object), None).unwrap();
        assert_eq!(open(&cache, &red), object);
        let used = std::fs::metadata(&object).unwrap().accessed().unwrap();
        assert!(
            used > std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000),
            "eviction still sees the object used"
        );
        assert_eq!(make(&thumbs, &image(&object), None).unwrap(), first);
        // Evicted, then extracted again.
        std::fs::remove_file(&object).unwrap();
        assert_eq!(open(&cache, &red), object);
        modify(&object, 2_000);
        assert_eq!(make(&thumbs, &image(&object), None).unwrap(), first);
        assert_eq!(std::fs::read_dir(&thumbs).unwrap().count(), 1);
        // Other bytes are another object, with its own thumbnail.
        let blue = crate::comment_attach::encode_png(2, 2, &[40, 40, 200, 255].repeat(4)).unwrap();
        let other = open(&cache, &blue);
        assert_ne!(make(&thumbs, &image(&other), None).unwrap().0, first.0);
    }

    /// Each file here can show another picture at the same path and length.
    #[test]
    fn a_file_changed_in_place_gets_a_new_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let cache = crate::media::cache_root(dir.path());
        let thumbs = cache.join("media-thumbnails");
        let objects = crate::media::objects_dir(dir.path());
        std::fs::create_dir_all(&objects).unwrap();
        let png = crate::comment_attach::encode_png(2, 2, &[255; 16]).unwrap();
        let linked = dir.path().join("plate.png");
        std::fs::write(&linked, &png).unwrap();
        // A sequence's manifest, whose frames are read in place.
        std::fs::write(dir.path().join("shot.0001.png"), &png).unwrap();
        let manifest = objects.join("0123abcd.png");
        let sequence = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: dir.path().to_owned(),
            prefix: "shot.".into(),
            suffix: ".png".into(),
            padding: 4,
            first: 1,
            last: 1,
            rate: [24, 1],
        };
        std::fs::write(&manifest, sequence.to_bytes()).unwrap();
        for path in [linked, manifest] {
            modify(&path, 1_000);
            let before = make(&thumbs, &image(&path), None).unwrap().0;
            assert_eq!(make(&thumbs, &image(&path), None).unwrap().0, before);
            modify(&path, 2_000);
            let after = make(&thumbs, &image(&path), None).unwrap().0;
            assert_ne!(after, before, "{}", path.display());
        }
    }
}

/// What `record` (an asset of the document) is made into: its kind as
/// imports write it (`kind`) or as older projects have it (`type`), and a
/// video's poster time from its length (`dur`): v1.2.0's, a tenth in, at
/// most half a second.
fn item_of(id: &str, record: &pm_model::doc::Node, path: PathBuf) -> Option<Item> {
    let text = |key: &str| {
        record
            .get(key)
            .and_then(|v| v.to_value().as_str().map(str::to_owned))
    };
    let kind = text("kind").or_else(|| text("type"))?;
    let duration = ["dur", "duration"]
        .iter()
        .find_map(|key| record.get(key).and_then(|d| d.to_value().as_f64()))
        .filter(|d| d.is_finite() && *d > 0.);
    matches!(kind.as_str(), "video" | "image" | "audio").then(|| Item {
        asset: id.to_owned(),
        at: (kind == "video").then(|| duration.map_or(0., |d| (d * 0.1).min(0.5))),
        kind,
        path,
    })
}

#[cfg(test)]
mod item_tests {
    use super::*;
    fn node(json: &str) -> pm_model::doc::Node {
        pm_model::doc::Node::from_value(pm_model::json::parse(json).unwrap(), 1)
    }
    /// Assets of both shapes get thumbnails: imported (`kind`, `dur`) and
    /// from older projects (`type`); compositions and models do not.
    #[test]
    fn assets_of_either_shape_get_a_thumbnail() {
        let p = PathBuf::from("/m/a.mov");
        let imported = item_of("a", &node(r#"{"kind":"video","dur":3}"#), p.clone()).unwrap();
        assert_eq!(imported.kind, "video");
        assert!((imported.at.unwrap() - 0.3).abs() < 1e-9);
        let older = item_of("a", &node(r#"{"type":"video","dur":20}"#), p.clone()).unwrap();
        assert_eq!(older.at, Some(0.5));
        let still = item_of("b", &node(r#"{"type":"image"}"#), p.clone()).unwrap();
        assert_eq!((still.kind.as_str(), still.at), ("image", None));
        assert!(item_of("c", &node(r#"{"type":"model"}"#), p).is_none());
    }
}

impl crate::session::Controller {
    /// The Project panel is shown: make the open project's thumbnails from
    /// here on.
    pub(crate) fn show_thumbnails(&mut self, cx: &mut gpui::Context<Self>) {
        if !self.thumbs.on {
            self.thumbs.on = true;
            self.want_thumbnails(cx);
        }
    }
    /// Queues the open project's media not asked for yet and starts making
    /// them, a few at a time, on the background executor. Each one made
    /// republishes the panels, so its card draws it.
    pub(crate) fn want_thumbnails(&mut self, cx: &mut gpui::Context<Self>) {
        if !self.thumbs.on {
            return;
        }
        let Some(published) = self.published.clone() else {
            return;
        };
        let Some(assets) = published.snapshot.root().and_then(|r| r.get("assets")) else {
            return;
        };
        let stamp = (
            published.snapshot.doc_id,
            assets.rev(),
            self.media_refresh.observation_epoch(),
            self.builtins.small.len(),
        );
        if self.thumbs.inputs == Some(stamp) {
            return;
        }
        self.thumbs.inputs = Some(stamp);
        let pm_model::doc::NodeKind::Object(assets) = assets.kind() else {
            return;
        };
        let items: Vec<Item> = assets
            .iter()
            .filter_map(|(id, record)| {
                let id = id.as_str()?;
                // Footage that is only here as a small copy shows that one.
                let small = || self.media.proxies.get(id).filter(|_| self.builtins.small.contains(id));
                let file = self.media_base.originals.get(id).or_else(small)?;
                item_of(id, record, file.clone())
            })
            .collect();
        self.thumbs.want(items);
        self.start_thumbnails(cx);
    }
    /// Thumbnails made reach the panel together, at most every quarter
    /// second: a bin of hundreds republished once per thumbnail made every
    /// frame of a scroll heavy while they were made.
    fn flush_thumbnails(&mut self, cx: &mut gpui::Context<Self>) {
        if std::mem::replace(&mut self.thumbs.flush_due, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |c, cx| {
                c.thumbs.flush_due = false;
                c.update_builtins(cx);
            });
        })
        .detach();
    }
    fn start_thumbnails(&mut self, cx: &mut gpui::Context<Self>) {
        let dir = crate::media::cache_root(&self.profile).join("media-thumbnails");
        let generation = self.thumbs.generation();
        for item in self.thumbs.start() {
            let dir = dir.clone();
            let make = cx.background_executor().spawn(async move {
                let ffmpeg = crate::pro_media::ffmpeg().map(|(ffmpeg, _)| ffmpeg);
                let made = make(&dir, &item, ffmpeg.as_deref());
                (item.asset, made)
            });
            cx.spawn(async move |this, cx| {
                let (asset, made) = make.await;
                let _ = this.update(cx, |c, cx| {
                    let drew = made.is_some();
                    c.thumbs.done(generation, asset, made);
                    c.start_thumbnails(cx);
                    if drew {
                        c.flush_thumbnails(cx);
                    }
                });
            })
            .detach();
        }
    }
}

#[test]
fn persisted_attachment_keys_are_confined_to_the_thumbnail_cache() {
    let root = std::path::Path::new("/synthetic/cache");
    assert_eq!(
        agent_cached_file(root, "agent-thumb/0123456789abcdef0123456789abcdef"),
        Some(root.join("0123456789abcdef0123456789abcdef.png"))
    );
    for key in [
        "agent-thumb/../../private/file",
        "thumb/0123",
        "agent-thumb/",
    ] {
        assert!(agent_cached_file(root, key).is_none());
    }
}
