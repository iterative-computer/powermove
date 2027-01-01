//! A comment's recording: the viewer as the person scrubs it, zooms, points
//! and draws on it, with their microphone, as one MP4 an agent can watch and listen to.
//! The same take as Powermove mobile's record button, with the same cues.
//!
//! The picture comes from this app's own window. The desktop handles
//! access to the microphone. The window has no pointer in it, so one
//! is drawn on each frame. A worker fits and encodes frames at
//! the clock's rate, repeating the last if the next one isn't ready.
#[cfg(target_os = "macos")]
use objc2::rc::{Allocated, Retained};
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyObject, Bool};
#[cfg(target_os = "macos")]
use objc2::{class, msg_send};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSBundle, NSError, NSNumber, NSString, NSURL};
use pm_shell::window_capture::Area;
#[cfg(target_os = "macos")]
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
use pm_audio::device::input::Microphone;

#[cfg(target_os = "macos")]
const VIDEO: &[&str] = &["h264_videotoolbox", "-allow_sw", "1"];
#[cfg(target_os = "macos")]
const AUDIO: &[&str] = &["-c", "copy"];
#[cfg(target_os = "linux")]
const AUDIO: &[&str] = &["-c:v", "copy", "-c:a", "aac", "-b:a", "96k", "-ar", "44100"];

const FPS: u32 = 15;
/// The recording's longest edge.
const EDGE: f64 = 1280.;
/// It ends by itself here: a longer one would not fit an attachment.
pub const LONGEST: f64 = 300.;
/// An attachment is at most 20 MB; past this the take is made smaller.
const FITS: u64 = 19 * 1024 * 1024;
const AUDIO_BITS: f64 = 96_000.;
/// How many microphone levels the controls show.
const LEVELS: usize = 60;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(target_os = "macos")]
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
    static AVEncoderBitRateKey: &'static NSString;
}

/// By when the comment's card is off the screen, once a take started.
const CLEARED: Duration = Duration::from_millis(200);
#[cfg(target_os = "macos")]
const NO_MIC: &str = "Allow the microphone for Powermove in System Settings › Privacy & Security to record.";
const NOT_STARTED: &str = "Couldn’t start recording. Check your microphone and free storage.";
const NOT_SAVED: &str = "The recording couldn’t be saved. Please try again.";

/// Development builds: `PM_SILENT_RECORDING` records silence, so a review on
/// screen neither asks for the microphone nor hears the room.
#[cfg(debug_assertions)]
pub(crate) fn silent() -> bool {
    std::env::var_os("PM_SILENT_RECORDING").is_some()
}
/// [`LONGEST`] seconds of silence at `to`, as the microphone would write it.
#[cfg(all(debug_assertions, target_os = "macos"))]
fn silence(ffmpeg: &Path, to: &Path) -> Result<(), String> {
    use std::ffi::OsStr;
    let input = format!("anullsrc=r=44100:cl=mono:d={LONGEST}");
    let args = ["-f", "lavfi", "-i", &input, "-c:a", "aac"].map(OsStr::new);
    run(ffmpeg, &[&args[..], &[to.as_os_str()]].concat())
}

/// Asks for the microphone (the system asks once); the answer comes on the
/// channel. A process without the usage string would be ended by the system,
/// so one is never asked for it.
#[cfg(target_os = "macos")]
pub fn ask_microphone() -> async_channel::Receiver<Result<(), String>> {
    let (tx, rx) = async_channel::bounded(1);
    #[cfg(debug_assertions)]
    if silent() {
        let _ = tx.try_send(Ok(()));
        return rx;
    }
    let told = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("NSMicrophoneUsageDescription"))
        .is_some();
    if !told {
        let _ = tx.try_send(Err("This copy of Powermove can’t use the microphone.".into()));
        return rx;
    }
    let block = block2::RcBlock::new(move |allowed: Bool| {
        let _ = tx.try_send(if allowed.as_bool() { Ok(()) } else { Err(NO_MIC.into()) });
    });
    // SAFETY: a class method of AVFAudio (macOS 14); AppKit keeps the block.
    unsafe {
        let _: () = msg_send![
            class!(AVAudioApplication),
            requestRecordPermissionWithCompletionHandler: &*block
        ];
    }
    rx
}
/// AVAudioRecorder writing AAC. Main thread.
#[cfg(target_os = "macos")]
pub(crate) struct Microphone(Retained<AnyObject>);
#[cfg(target_os = "macos")]
impl Microphone {
    fn start(file: &Path) -> Option<Self> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
        // SAFETY: constants of AVFAudio, and its documented initializer with
        // the number types each key takes.
        unsafe {
            let settings: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), dictionary];
            for (key, value) in [
                (AVFormatIDKey, NSNumber::new_u32(u32::from_be_bytes(*b"aac "))),
                (AVSampleRateKey, NSNumber::new_f64(44_100.)),
                (AVNumberOfChannelsKey, NSNumber::new_i32(1)),
                (AVEncoderBitRateKey, NSNumber::new_i32(AUDIO_BITS as i32)),
            ] {
                let _: () = msg_send![&*settings, setObject: &*value, forKey: key];
            }
            let new: Allocated<AnyObject> = msg_send![class!(AVAudioRecorder), alloc];
            let made: Result<Retained<AnyObject>, Retained<NSError>> =
                msg_send![new, initWithURL: &*url, settings: &*settings, error: _];
            let recorder = made.ok()?;
            let _: () = msg_send![&*recorder, setMeteringEnabled: true];
            let on: bool = msg_send![&*recorder, record];
            on.then_some(Self(recorder))
        }
    }
    fn running(&self) -> bool {
        unsafe { msg_send![&*self.0, isRecording] }
    }
    /// How loud it is now, 0 to 1.
    fn level(&self) -> f32 {
        let power: f32 = unsafe {
            let _: () = msg_send![&*self.0, updateMeters];
            msg_send![&*self.0, averagePowerForChannel: 0isize]
        };
        ((power + 56.) / 56.).clamp(0., 1.)
    }
}
#[cfg(target_os = "macos")]
impl Drop for Microphone {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.0, stop];
        }
    }
}

/// What the camera is pointed at: the editor window's number and the
/// viewer's place on screen, in global top-left points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub window: u32,
    pub area: Area,
}

/// What the cues need to know at a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Composition seconds.
    pub position: f64,
    /// How much larger than fitted the picture is, and the middle of what is
    /// shown, 0 to 1 across the picture from its top left.
    pub zoom: f64,
    pub center: [f64; 2],
}

/// Recording seconds → project seconds, in the phone's own notation, so the
/// agents read both alike.
#[derive(Debug, Default)]
pub struct Cues {
    lines: Vec<String>,
    last: Option<(f64, f64)>,
    view: Option<(View, f64)>,
}
impl Cues {
    /// True when the playhead moved since the last cue.
    pub fn at(&mut self, time: f64, now: View) {
        let moved = self.last.is_none_or(|(_, position)| (now.position - position).abs() > 0.025);
        let settled = self.last.is_none_or(|(at, _)| time - at >= 0.35);
        if moved && settled {
            self.lines.push(format!("{time:.2}→{:.3}", now.position));
            self.last = Some((time, now.position));
        }
        let changed = self.view.is_none_or(|(v, at)| {
            (v.zoom != now.zoom || v.center != now.center) && time - at >= 0.35
        });
        if changed {
            if now.zoom > 1.01 || self.view.is_some_and(|(v, _)| v.zoom > 1.01) {
                self.lines.push(format!(
                    "View {time:.2}→{:.3} {:.2}x center {:.3},{:.3}",
                    now.position, now.zoom, now.center[0], now.center[1]
                ));
            }
            self.view = Some((now, time));
        }
    }
    pub fn ink(&mut self, time: f64, position: f64) {
        self.lines.push(format!("Ink {time:.2}→{position:.3}"));
    }
    pub fn text(&self) -> String {
        self.lines.join(", ")
    }
}

/// The recording's size for a viewer `w` by `h` points: its own, at most
/// [`EDGE`] long, both even as H.264 wants them.
pub fn dimensions(w: f64, h: f64) -> (u32, u32) {
    let scale = (EDGE / w.max(h).max(1.)).min(1.);
    let even = |v: f64| ((v * scale / 2.).floor() as u32 * 2).max(2);
    (even(w), even(h))
}

/// `image` fitted whole into `w` by `h` over black: as it is when it already
/// has that size, which it has until the viewer is resized mid-take.
fn fit(image: image::RgbaImage, w: u32, h: u32) -> Vec<u8> {
    if image.dimensions() == (w, h) {
        return image.into_raw();
    }
    let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
    let scale = (f64::from(w) / iw).min(f64::from(h) / ih);
    let to = |v: f64, most: u32| ((v * scale).round() as u32).clamp(1, most);
    let (fw, fh) = (to(iw, w), to(ih, h));
    let small = image::imageops::resize(&image, fw, fh, image::imageops::FilterType::Triangle);
    let mut out = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]));
    image::imageops::overlay(&mut out, &small, i64::from((w - fw) / 2), i64::from((h - fh) / 2));
    out.into_raw()
}

/// Reads the window; a check's own picture in its place.
#[cfg(test)]
type Camera = fn(Shot) -> Option<image::RgbaImage>;
#[cfg(target_os = "macos")]
pub fn window_camera(shot: Shot) -> Option<image::RgbaImage> {
    let mut image = pm_shell::window_capture::capture(shot.window, Some(shot.area), true)?;
    if let Some(at) = pointer() {
        point_out(&mut image, shot.area, at);
    }
    Some(image)
}

/// Where the pointer is, in global top-left points. Any thread; asks for no
/// permission.
#[cfg(target_os = "macos")]
fn pointer() -> Option<[f64; 2]> {
    use std::ffi::c_void;
    #[repr(C)]
    struct At {
        x: f64,
        y: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> At;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }
    // SAFETY: an event made of no source carries the pointer's place; it is
    // released once read.
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return None;
        }
        let At { x, y } = CGEventGetLocation(event);
        CFRelease(event);
        Some([x, y])
    }
}
/// The arrow, its tip at the origin, in points.
const ARROW: [[f64; 2]; 7] =
    [[0., 0.], [0., 16.2], [3.7, 12.8], [6.1, 18.4], [8.6, 17.3], [6.2, 11.8], [11.4, 11.6]];
/// Its white edge.
const EDGING: f64 = 1.2;

/// Draws the arrow on `image`, a picture of `area`, when `at` is in it. A
/// little larger than on screen, and as large again as a big viewer is made
/// smaller for the movie, so it is seen in a small frame too. Always the
/// arrow: the crosshair of the drawing is too fine to follow.
fn point_out(image: &mut image::RgbaImage, area: Area, at: [f64; 2]) {
    let (x, y) = (at[0] - area.x, at[1] - area.y);
    if !(area.w > 0. && area.h > 0. && x >= 0. && y >= 0. && x < area.w && y < area.h) {
        return;
    }
    // Pixels to a point of the picture, and of the arrow.
    let scale = f64::from(image.width()) / area.w;
    let arrow = scale * 1.3 * (area.w.max(area.h) / EDGE).max(1.);
    let tip = [x * scale, y * scale];
    let reach = |tip: f64, most: u32, far: f64| {
        let from = (tip - 2. * arrow).floor().max(0.) as u32;
        from..((tip + far * arrow).ceil().max(0.) as u32).min(most)
    };
    let (width, height) = image.dimensions();
    for py in reach(tip[1], height, 21.) {
        for px in reach(tip[0], width, 14.) {
            let p = [
                (f64::from(px) + 0.5 - tip[0]) / arrow,
                (f64::from(py) + 0.5 - tip[1]) / arrow,
            ];
            // Distance to the outline, negative inside.
            let (mut near, mut inside) = (f64::MAX, false);
            for i in 0..ARROW.len() {
                let (a, b) = (ARROW[i], ARROW[(i + 1) % ARROW.len()]);
                let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
                let t = (ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1]);
                let t = t.clamp(0., 1.);
                near = near.min((ap[0] - ab[0] * t).hypot(ap[1] - ab[1] * t));
                if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / ab[1] * ab[0] {
                    inside = !inside;
                }
            }
            let out = if inside { -near } else { near };
            let cover = |d: f64| (0.5 - d * arrow).clamp(0., 1.);
            let (white, black) = (cover(out - EDGING), cover(out));
            if white <= 0. {
                continue;
            }
            let pixel = image.get_pixel_mut(px, py);
            for c in &mut pixel.0[..3] {
                *c = ((f64::from(*c) * (1. - white) + 255. * white) * (1. - black)).round() as u8;
            }
            pixel.0[3] = 255;
        }
    }
}

fn run(ffmpeg: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let done = Command::new(ffmpeg)
        .args(["-v", "error", "-nostdin", "-y"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    done.is_ok_and(|s| s.success()).then_some(()).ok_or_else(|| NOT_SAVED.to_owned())
}

/// Films until `stop`, keeping as many frames as the clock has passed.
fn film(
    ffmpeg: &Path,
    #[cfg(target_os = "macos")] out: &Path,
    #[cfg(target_os = "linux")] mut video: linux::Video,
    shot: &Mutex<Shot>,
    stop: &AtomicBool,
    began: Instant,
    camera: impl Fn(Shot) -> Option<image::RgbaImage> + Send + 'static,
) -> Result<(), String> {
    let first = lock(shot).area;
    #[cfg(target_os = "linux")]
    let (w, h) = video.size();
    #[cfg(target_os = "linux")]
    let mut append = |frame: &[u8]| video.write(frame);
    #[cfg(target_os = "macos")]
    let (w, h) = dimensions(first.w, first.h);
    #[cfg(target_os = "macos")]
    let mut encoder = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"])
        .arg(format!("{w}x{h}"))
        .arg("-r")
        .arg(FPS.to_string())
        .args(["-i", "-", "-c:v"])
        .args(VIDEO)
        .args(["-b:v", "1600k"])
        .args(["-g", "30", "-pix_fmt", "yuv420p"])
        .arg(out)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| NOT_STARTED.to_owned())?;
    #[cfg(target_os = "macos")]
    let mut pipe = encoder.stdin.take().ok_or(NOT_STARTED)?;
    #[cfg(target_os = "macos")]
    let mut append = |frame: &[u8]| pipe.write_all(frame).map_err(|_| NOT_SAVED.to_owned());
    let mut written = 0u64;
    let mut frame: Option<Vec<u8>> = None;
    // The comment's card leaves the screen as the take starts: the picture
    // without it is the take's from its first frame.
    std::thread::sleep(CLEARED);
    let result = 'capture: loop {
        let ending = stop.load(Ordering::Acquire);
        let mut now = *lock(shot);
        // Whole points, as the size is: an exact fit is never resampled.
        now.area.w = now.area.w.floor();
        now.area.h = now.area.h.floor();
        if (now.area.w, now.area.h) == (first.w.floor(), first.h.floor()) && f64::from(w) >= first.w - 2. {
            (now.area.w, now.area.h) = (f64::from(w), f64::from(h));
        }
        if let Some(image) = camera(now).filter(|i| i.width() > 0 && i.height() > 0) {
            frame = Some(fit(image, w, h));
        }
        let due = (began.elapsed().as_secs_f64() * f64::from(FPS)) as u64 + 1;
        if let Some(frame) = &frame {
            while written < due {
                if let Err(error) = append(frame) {
                    break 'capture Err(error);
                }
                written += 1;
            }
        }
        if ending {
            break if written > 0 { Ok(()) } else { Err(NOT_SAVED.to_owned()) };
        }
        let next = began + Duration::from_secs_f64(due as f64 / f64::from(FPS));
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    };
    #[cfg(target_os = "linux")]
    return result.and_then(|()| video.finish(ffmpeg));
    #[cfg(target_os = "macos")]
    {
        drop(pipe);
        let ended = encoder.wait().is_ok_and(|s| s.success());
        result.and_then(|()| ended.then_some(()).ok_or_else(|| NOT_SAVED.to_owned()))
    }
}

/// Puts the picture and the voice in one file, small enough to attach.
fn join(ffmpeg: &Path, video: &Path, audio: &Path, out: &Path, seconds: f64) -> Result<(), String> {
    use std::ffi::OsStr;
    let o = OsStr::new;
    let mut args = vec![
        o("-i"), video.as_os_str(), o("-i"), audio.as_os_str(), o("-map"), o("0:v"), o("-map"), o("1:a"),
    ];
    args.extend(AUDIO.iter().copied().map(o));
    args.extend([o("-shortest"), o("-movflags"), o("+faststart"), out.as_os_str()]);
    run(ffmpeg, &args)?;
    if std::fs::metadata(out).map_err(|_| NOT_SAVED)?.len() <= FITS {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let _ = seconds;
        Err("The recording is too large to attach. Try a shorter take.".into())
    }
    #[cfg(target_os = "macos")]
    shrink(ffmpeg, out, seconds)
}

#[cfg(target_os = "macos")]
fn shrink(ffmpeg: &Path, out: &Path, seconds: f64) -> Result<(), String> {
    let o = std::ffi::OsStr::new;
    let bits = (FITS as f64 * 8. * 0.9 / seconds.max(1.) - AUDIO_BITS).max(150_000.) as u64;
    let small = out.with_extension("small.mp4");
    let bitrate = bits.to_string();
    let mut args = vec![o("-i"), out.as_os_str(), o("-c:v")];
    args.extend(VIDEO.iter().copied().map(o));
    args.extend([
        o("-b:v"), o(&bitrate), o("-pix_fmt"), o("yuv420p"), o("-c:a"), o("copy"),
        o("-movflags"), o("+faststart"), small.as_os_str(),
    ]);
    run(ffmpeg, &args)?;
    std::fs::rename(&small, out).map_err(|_| NOT_SAVED.to_owned())
}

/// A finished take.
#[derive(Clone, Debug, PartialEq)]
pub struct Take {
    pub path: PathBuf,
    pub seconds: f64,
    pub cues: String,
}

/// A take under way. Dropping it ends it and removes what it wrote.
pub struct Recorder {
    microphone: Option<Microphone>,
    #[cfg(target_os = "linux")]
    frames: Option<linux::Frames>,
    shot: Arc<Mutex<Shot>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Result<(), String>>>,
    began: Instant,
    pub cues: Cues,
    pub levels: Vec<f32>,
    ffmpeg: PathBuf,
    /// Holds the parts until they are one file; gone with it.
    parts: Option<tempfile::TempDir>,
}
impl Recorder {
    #[cfg(target_os = "macos")]
    pub fn start(ffmpeg: PathBuf, shot: Shot) -> Result<Self, String> {
        let parts = tempfile::tempdir().map_err(|_| NOT_STARTED)?;
        #[cfg(debug_assertions)]
        if silent() {
            silence(&ffmpeg, &parts.path().join("voice.m4a"))?;
            return Self::film(ffmpeg, shot, parts, None, window_camera);
        }
        let microphone = Microphone::start(&parts.path().join("voice.m4a")).ok_or(NOT_STARTED)?;
        Self::film(ffmpeg, shot, parts, Some(microphone), window_camera)
    }
    #[cfg(test)]
    pub(crate) fn test_film(
        ffmpeg: PathBuf, shot: Shot, parts: tempfile::TempDir, camera: Camera,
    ) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        let video = linux::Video::open(parts.path(), shot, None)?;
        Self::film(ffmpeg, shot, parts, None, #[cfg(target_os = "linux")] video, camera)
    }
    fn film(
        ffmpeg: PathBuf,
        shot: Shot,
        parts: tempfile::TempDir,
        microphone: Option<Microphone>,
        #[cfg(target_os = "linux")] video: linux::Video,
        camera: impl Fn(Shot) -> Option<image::RgbaImage> + Send + 'static,
    ) -> Result<Self, String> {
        let (began, stop) = (Instant::now(), Arc::new(AtomicBool::new(false)));
        let shot = Arc::new(Mutex::new(shot));
        let worker = {
            let (ffmpeg, shot, stop) = (ffmpeg.clone(), shot.clone(), stop.clone());
            #[cfg(target_os = "macos")]
            let video = parts.path().join("picture.mp4");
            std::thread::Builder::new()
                .name("pm-comment-recording".into())
                .spawn(move || {
                    #[cfg(target_os = "macos")]
                    let video = video.as_path();
                    film(&ffmpeg, video, &shot, &stop, began, camera)
                })
                .map_err(|_| NOT_STARTED)?
        };
        Ok(Self {
            microphone,
            #[cfg(target_os = "linux")]
            frames: None,
            shot,
            stop,
            worker: Some(worker),
            began,
            cues: Cues::default(),
            levels: vec![],
            ffmpeg,
            parts: Some(parts),
        })
    }
    pub fn seconds(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }
    /// Where the viewer is now and what it shows. False once the take ended
    /// by itself: its longest, a microphone unplugged, a full disk.
    pub fn tick(&mut self, shot: Option<Shot>, view: View) -> bool {
        if let Some(shot) = shot {
            *lock(&self.shot) = shot;
        }
        if let Some(mic) = &self.microphone {
            self.levels.push(mic.level());
            if self.levels.len() > LEVELS {
                self.levels.remove(0);
            }
        }
        let seconds = self.seconds();
        // The opening view covers the take from zero, even when starting
        // the encoder thread delayed the first tick.
        let at = if self.cues.last.is_none() { 0. } else { seconds };
        self.cues.at(at, view);
        seconds < LONGEST
            && self.microphone.as_ref().is_none_or(Microphone::running)
            && self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }
    /// Something is being drawn at `position`.
    pub fn ink(&mut self, position: f64) {
        let seconds = self.seconds();
        self.cues.ink(seconds, position);
    }
    /// Ends the take. The rest, on any thread, writes it to `to`.
    pub fn finish(mut self, to: PathBuf) -> impl FnOnce() -> Result<Take, String> + Send + 'static {
        let seconds = self.seconds();
        self.stop.store(true, Ordering::Release);
        // The recorder's file is whole once it has stopped.
        #[cfg(target_os = "macos")]
        drop(self.microphone.take());
        #[cfg(target_os = "linux")]
        let voice_writer = self.microphone.take().map(Microphone::stop);
        let (worker, parts, ffmpeg, cues) =
            (self.worker.take(), self.parts.take(), self.ffmpeg.clone(), self.cues.text());
        move || {
            let parts = parts.ok_or(NOT_SAVED)?;
            worker.ok_or(NOT_SAVED)?.join().map_err(|_| NOT_SAVED.to_owned())??;
            #[cfg(target_os = "linux")]
            if let Some(writer) = voice_writer {
                writer.join().map_err(|_| NOT_SAVED)?.map_err(|_| linux::NO_MIC)?;
            }
            if let Some(folder) = to.parent() {
                std::fs::create_dir_all(folder).map_err(|_| NOT_SAVED)?;
            }
            let picture = parts.path().join("picture.mp4");
            let voice = parts.path().join(if cfg!(target_os = "macos") { "voice.m4a" } else { "voice.wav" });
            join(&ffmpeg, &picture, &voice, &to, seconds).inspect_err(|_| {
                let _ = std::fs::remove_file(&to);
            })?;
            Ok(Take { path: to, seconds, cues })
        }
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.microphone = None;
        // The worker ends within a frame; its folder goes after it.
        if let (Some(worker), Some(parts)) = (self.worker.take(), self.parts.take()) {
            std::thread::spawn(move || {
                let _ = worker.join();
                drop(parts);
            });
        }
    }
}

#[cfg(test)]
pub(crate) fn test_voice(_ffmpeg: &Path, dir: &Path) {
    #[cfg(target_os = "linux")]
    linux::silent_voice(dir, 3).unwrap();
    #[cfg(target_os = "macos")]
    {
        let voice = dir.join("voice.m4a");
        let made = Command::new(_ffmpeg)
            .args(["-v", "error", "-f", "s16le", "-ar", "44100", "-ac", "1", "-t", "3", "-i", "/dev/zero"])
            .args(["-c:a", "aac"])
            .arg(&voice)
            .status()
            .unwrap();
        assert!(made.success());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(position: f64, zoom: f64) -> View {
        View { position, zoom, center: [0.5, 0.25] }
    }

    #[test]
    fn cues_say_which_moment_each_second_shows() {
        let mut cues = Cues::default();
        cues.at(0., view(1.5, 1.));
        cues.at(0.1, view(1.51, 1.));
        cues.at(0.2, view(2., 1.));
        assert_eq!(cues.text(), "0.00→1.500", "a still playhead, and one just told, add nothing");
        cues.at(0.5, view(2.25, 1.));
        cues.ink(0.8, 2.25);
        cues.at(1., view(2.25, 2.));
        assert_eq!(
            cues.text(),
            "0.00→1.500, 0.50→2.250, Ink 0.80→2.250, View 1.00→2.250 2.00x center 0.500,0.250"
        );
    }
    #[test]
    fn a_recording_keeps_the_viewers_shape() {
        assert_eq!(dimensions(903., 433.), (902, 432));
        assert_eq!(dimensions(2560., 1441.), (1280, 720));
        assert_eq!(dimensions(0., 0.), (2, 2));
        let tall = image::RgbaImage::from_pixel(10, 40, image::Rgba([255, 0, 0, 255]));
        let out = fit(tall, 20, 20);
        let at = |x: usize| &out[(10 * 20 + x) * 4..][..3];
        assert_eq!((at(0), at(10)), (&[0, 0, 0][..], &[255, 0, 0][..]), "whole, over black");
    }
    #[test]
    fn the_pointer_is_drawn_where_it_is_and_only_over_the_viewer() {
        let area = Area { x: 100., y: 50., w: 200., h: 100. };
        let grey = image::RgbaImage::from_pixel(200, 100, image::Rgba([90, 90, 90, 255]));
        let mut seen = grey.clone();
        point_out(&mut seen, area, [150., 80.]);
        // The tip at 50, 30: black inside, a white edge, nothing further off.
        assert_eq!(seen.get_pixel(54, 42).0, [0, 0, 0, 255]);
        assert!(seen.get_pixel(49, 40).0[0] > 245, "{:?}", seen.get_pixel(49, 40));
        assert_eq!(seen.get_pixel(40, 30).0, [90, 90, 90, 255]);
        assert_eq!(seen.get_pixel(50, 60).0, [90, 90, 90, 255]);
        // Outside the viewer: the picture as it is. At its corner: no panic.
        let mut off = grey.clone();
        point_out(&mut off, area, [99., 80.]);
        point_out(&mut off, area, [150., 150.]);
        assert_eq!(off, grey);
        point_out(&mut off, area, [299.5, 149.5]);
        assert_ne!(off, grey);
    }
    /// The whole way with a drawn picture and a silent voice: no microphone,
    /// window or person is needed.
    #[test]
    fn a_take_becomes_one_movie_as_long_as_it_ran() {
        let Some((ffmpeg, _)) = crate::pro_media::ffmpeg() else {
            eprintln!("no FFmpeg here: skipped");
            return;
        };
        let parts = tempfile::tempdir().unwrap();
        test_voice(&ffmpeg, parts.path());
        let shot = Shot { window: 0, area: Area { x: 0., y: 0., w: 320., h: 180. } };
        let camera: Camera =
            |s| Some(image::RgbaImage::from_pixel(s.area.w as u32, s.area.h as u32, image::Rgba([9, 90, 200, 255])));
        let mut take = Recorder::test_film(ffmpeg, shot, parts, camera).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        for i in 0..10 {
            assert!(take.tick(Some(shot), view(f64::from(i) * 0.1, 1.)));
            std::thread::sleep(Duration::from_millis(100));
        }
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("new").join("Recording.mp4");
        let take = take.finish(to.clone())().unwrap();
        assert_eq!(take.path, to);
        assert!(take.cues.starts_with("0.00→0.000"), "{}", take.cues);
        let probe = pm_media::probe::probe(&to).unwrap().probe;
        let long = probe.duration_us.unwrap() as f64 / 1e6;
        assert!((long - take.seconds).abs() < 0.3, "{long} for {}", take.seconds);
    }
}
