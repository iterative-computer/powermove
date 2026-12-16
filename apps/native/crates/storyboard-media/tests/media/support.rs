//! Fixtures and waiting for the media tests.
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use pm_storyboard_media::Media;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Turns the current thread's run loop for up to `time`.
pub fn turn(time: Duration) {
    // SAFETY: the default mode; a date `time` from now.
    unsafe {
        NSRunLoop::currentRunLoop().runMode_beforeDate(
            NSDefaultRunLoopMode,
            &NSDate::dateWithTimeIntervalSinceNow(time.as_secs_f64()),
        );
    }
}

/// Waits (turning the run loop when on the main thread) until `done`.
pub fn until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    let main = objc2::MainThreadMarker::new().is_some();
    while !done() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        if main {
            turn(Duration::from_millis(2));
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

pub fn media() -> Media {
    Media::system_default().expect("a Metal device")
}

/// The engine's shared media fixtures (engine/fixtures).
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures")
        .join(name)
}

static SCRATCH: OnceLock<PathBuf> = OnceLock::new();

/// A folder for this run's generated media, removed when the run ends
/// (`remove_scratch`).
pub fn scratch() -> &'static Path {
    SCRATCH.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("storyboard-media-")
            .tempdir()
            .unwrap()
            .keep()
    })
}

pub fn remove_scratch() {
    if let Some(dir) = SCRATCH.get() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

pub fn ffmpeg() -> PathBuf {
    for candidate in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        if Path::new(candidate).exists() {
            return candidate.into();
        }
    }
    PathBuf::from("ffmpeg")
}

/// Makes `name` in the scratch folder with FFmpeg (once per run).
pub fn generated(name: &str, args: &[&str]) -> PathBuf {
    let out = scratch().join(name);
    if out.exists() {
        return out;
    }
    // Homebrew's FFmpeg loads its own libraries, not the engine's.
    let status = Command::new(ffmpeg())
        .env_remove("DYLD_LIBRARY_PATH")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .arg(&out)
        .status()
        .expect("FFmpeg runs (the media tests generate their footage with it)");
    assert!(status.success(), "FFmpeg could not make {name}");
    out
}

/// One second of 10-bit HEVC whose left half carries `left` and right half
/// `right` (8-bit code values of a grey), tagged with `transfer`. The greys
/// go through RGB on the way to 10-bit Y′CbCr: scaled up from 8-bit Y′CbCr,
/// their chroma would land at 514 rather than 512 and PQ shows that as a
/// magenta cast.
pub fn hdr_pattern(name: &str, transfer: &str, left: u8, right: u8) -> PathBuf {
    let filter = format!(
        "color=c=0x{left:02X}{left:02X}{left:02X}:s=160x180:r=30:d=1[a];\
         color=c=0x{right:02X}{right:02X}{right:02X}:s=160x180:r=30:d=1[b];\
         [a][b]hstack,format=gbrp,format=yuv420p10le"
    );
    let params =
        format!("colorprim=bt2020:transfer={transfer}:colormatrix=bt2020nc:log-level=error",);
    generated(
        name,
        &[
            "-f",
            "lavfi",
            "-i",
            &filter,
            "-c:v",
            "libx265",
            "-x265-params",
            &params,
            "-tag:v",
            "hvc1",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            transfer,
            "-colorspace",
            "bt2020nc",
            "-pix_fmt",
            "yuv420p10le",
        ],
    )
}

/// A pixel `[b, g, r, a]` of a BGRA picture.
pub fn pixel(media: &Media, picture: &pm_storyboard_media::Picture, x: u32, y: u32) -> [u8; 4] {
    let bytes = media.read_pixels(picture);
    let i = ((y * picture.width() + x) * 4) as usize;
    [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]
}
