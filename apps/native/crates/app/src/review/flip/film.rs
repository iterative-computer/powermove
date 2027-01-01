//! The video the watcher watched, for our own viewer to play: the file as the
//! one clip of a composition as large and as fast as it is. It stands where it
//! was in the composition it was made from, so that both have one time and the
//! timeline's playhead is the film's.
use crate::{review::files::Held, session::Controller};
use pm_cloud_client::wire::{Uuid, reviews::{Film, Rate, ReviewVideo}};
use pm_engine_service::{EngineService, MediaCatalog, Output, Viewer, ViewerConfig};
#[cfg(target_os = "macos")]
use pm_engine_service::layers::configure_layer;
use pm_kernel::Snapshot;
use pm_protocol::{clock::TransportCommand, common::{TICKS_PER_SECOND, Ticks}};
use serde_json::json;
use std::path::Path;

pub(super) const COMPOSITION: &str = "film";

/// Which moment of the composition each frame of a video is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frames {
    pub rate: pm_time::Rate,
    /// Ticks of one, which are whole: a sum of seconds would be a frame off
    /// before long.
    each: i64,
    /// How many of them there are before the first.
    before: i64,
    pub count: u32,
}
impl Frames {
    /// `None`: a rate no composition has.
    pub fn of(video: &ReviewVideo) -> Option<Self> {
        Self::new(&video.film, video.range.start)
    }
    pub fn new(film: &Film, start: i64) -> Option<Self> {
        let Rate { num, den } = film.frame_rate;
        let rate = pm_time::Rate::new(num.into(), den.into()).ok()?;
        let each = rate.exact_frame_ticks().filter(|each| *each > 0)?;
        Some(Self { rate, each, before: start.max(0) / each, count: film.frames.max(1) })
    }
    pub fn begins(&self, n: u32) -> Ticks {
        Ticks::new((self.before + i64::from(n.min(self.count - 1))) * self.each).unwrap_or(Ticks::ZERO)
    }
    pub fn end(&self) -> Ticks {
        Ticks::new((self.before + i64::from(self.count)) * self.each).unwrap_or(Ticks::ZERO)
    }
    /// The frame that shows at `at`; before the first it is that one.
    pub fn at(&self, at: Ticks) -> u32 {
        let n = at.get().div_euclid(self.each) - self.before;
        u32::try_from(n.max(0)).unwrap_or(u32::MAX).min(self.count - 1)
    }
    /// The same of a moment in seconds, which is as good as on a frame's edge
    /// when it is that near.
    pub fn at_seconds(&self, at: f64) -> u32 {
        self.at(Ticks::new((at.max(0.) * TICKS_PER_SECOND as f64).round() as i64 + self.each / 1000).unwrap_or(Ticks::ZERO))
    }
}
pub(super) fn seconds(at: Ticks) -> f64 {
    at.get() as f64 / TICKS_PER_SECOND as f64
}

/// What a video is drawn in.
#[cfg(target_os = "macos")]
pub(super) type Layer = metal::MetalLayer;
#[cfg(not(target_os = "macos"))]
pub(super) type Layer = ();

/// What the viewer shows of it.
struct Reel {
    snapshot: Snapshot,
    media: MediaCatalog,
}
fn reel(file: &Path, film: &Film, frames: &Frames) -> Option<Reel> {
    let (w, h) = (film.width, film.height);
    let (from, end) = (seconds(frames.begins(0)), seconds(frames.end()));
    let still = |v: f64| json!({ "v": v, "kf": [], "expr": null });
    let project = json!({
        "id": "film", "name": "", "compId": COMPOSITION, "compName": "", "w": w, "h": h,
        "fps": frames.rate.to_f64(), "fpsRational": [film.frame_rate.num, film.frame_rate.den], "dur": end, "bg": "#000000",
        "assets": { "film": { "id": "film", "name": "", "kind": "video", "type": "video", "w": w, "h": h, "dur": end - from, "path": file } },
        "layers": [{
            "id": "film", "type": "video", "name": "", "from": from, "dur": end - from, "on": true, "solo": false, "mblur": false,
            "p": {
                "position.x": still(f64::from(w) / 2.), "position.y": still(f64::from(h) / 2.),
                "anchor.x": still(0.), "anchor.y": still(0.), "scale.x": still(100.), "scale.y": still(100.),
                "rotation": still(0.), "opacity": still(100.),
            },
            "fx": [], "masks": [],
            "d": { "asset": "film", "trim": 0, "speed": 1, "w": w, "h": h, "embeddedAudio": film.audio },
        }],
        "comps": {},
    });
    let project = pm_model::json::parse(&project.to_string()).ok()?;
    let snapshot = pm_kernel::detached_publication("film", project).snapshot;
    let mut media = MediaCatalog::default();
    media.originals.insert("film".into(), file.to_owned());
    // It is what the watcher saw, never a smaller copy of that.
    media.play_original.insert("film".into());
    Some(Reel { snapshot, media })
}

/// A video with its viewer, kept from one turn to the next.
pub(super) struct Screen {
    pub video: Uuid,
    pub viewer: Viewer,
    pub document: u64,
    /// What it was last drawn in, while the window's place is the editor's.
    pub layer: Option<Layer>,
    /// Whether it was told that it can be seen.
    pub shown: Option<bool>,
    /// Its file stays as long as it may be played.
    _file: Held,
}
impl Drop for Screen {
    fn drop(&mut self) {
        // Its sound ends now, and not with its last frame.
        let _ = self.viewer.command(TransportCommand::Pause);
        self.viewer.retire();
    }
}
impl Screen {
    /// Has the file be ready to play in `layer`.
    pub fn open(v: &Controller, video: &ReviewVideo, frames: &Frames, file: Held, layer: &Layer) -> anyhow::Result<Self> {
        let reel = reel(file.path(), &video.film, frames).ok_or_else(|| anyhow::anyhow!("its measures make no composition"))?;
        let document = reel.snapshot.doc_id;
        let viewer = v.engine.viewer(ViewerConfig {
            snapshot: reel.snapshot,
            composition: COMPOSITION.into(),
            media: reel.media,
            #[cfg(target_os = "macos")]
            output: crate::viewer2::output_of(layer, &v.host.borrow().window),
            #[cfg(target_os = "macos")]
            layer: Some(layer.clone()),
            #[cfg(not(target_os = "macos"))]
            output: Output { width: video.film.width, height: video.film.height, display: 0, headroom: 1., crop: None },
            rate: frames.rate,
            end: Some(frames.end().get()),
            audio: true,
        })?;
        #[cfg(target_os = "macos")]
        let mtm = objc2::MainThreadMarker::new().expect("the main thread");
        #[cfg(target_os = "macos")]
        let _ = viewer.mastering(mtm, v.output_mode.mastering());
        #[cfg(not(target_os = "macos"))]
        let _ = layer;
        let _ = viewer.media_mode(pm_engine_service::MediaMode::Originals);
        let _ = viewer.adapt_drags(false);
        Ok(Self { video: video.id.clone(), viewer, document, layer: None, shown: None, _file: file })
    }
}
/// A viewer of the same video that nobody sees or hears, for its pictures.
pub(super) struct Unseen(Viewer);
impl Drop for Unseen {
    fn drop(&mut self) {
        self.0.retire();
    }
}
impl std::ops::Deref for Unseen {
    type Target = Viewer;
    fn deref(&self) -> &Viewer {
        &self.0
    }
}
pub(super) fn unseen(engine: &EngineService, video: &ReviewVideo, frames: &Frames, file: &Held) -> anyhow::Result<Unseen> {
    let reel = reel(file.path(), &video.film, frames).ok_or_else(|| anyhow::anyhow!("its measures make no composition"))?;
    let viewer = engine.viewer(ViewerConfig {
        snapshot: reel.snapshot,
        composition: COMPOSITION.into(),
        media: reel.media,
        output: Output { width: video.film.width, height: video.film.height, display: 0, headroom: 1., crop: None },
        #[cfg(target_os = "macos")]
        layer: None,
        rate: frames.rate,
        end: Some(frames.end().get()),
        audio: false,
    })?;
    let _ = viewer.media_mode(pm_engine_service::MediaMode::Originals);
    Ok(Unseen(viewer))
}
/// The layer the window's viewer draws in now.
pub(super) fn own_layer(v: &Controller) -> Layer {
    #[cfg(target_os = "macos")]
    return v.host.borrow().viewer_layer();
    #[cfg(not(target_os = "macos"))]
    let _ = v;
}
#[cfg(not(target_os = "macos"))]
pub(super) fn layer(_: &Controller) -> Layer {}
/// A layer for a video to be drawn in.
#[cfg(target_os = "macos")]
pub(super) fn layer(v: &Controller) -> Layer {
    let layer = metal::MetalLayer::new();
    let mtm = objc2::MainThreadMarker::new().expect("the main thread");
    let _ = configure_layer(mtm, &layer, &v.engine.metal_device());
    layer
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{io::Write as _, path::PathBuf, process::{Command, Stdio}, time::{Duration, Instant}};

    const W: usize = 320;
    const H: usize = 180;
    pub const BITS: usize = 12;
    /// A video as a send makes it, H.264 with frames that wait for later ones
    /// and sound, in which every frame says its number: twelve bars, white for
    /// a one.
    pub fn numbered(dir: &Path, rate: Rate, frames: u32) -> (PathBuf, Film) {
        let path = dir.join(format!("{}-{}.mp4", rate.num, rate.den));
        let ffmpeg = PathBuf::from(std::env::var_os("PM_FFMPEG_DIR").expect("source env-native.sh first")).join("bin/ffmpeg");
        let ffmpeg = if ffmpeg.is_file() && has_x264(&ffmpeg) { ffmpeg } else { "ffmpeg".into() };
        let fps = format!("{}/{}", rate.num, rate.den);
        let mut child = Command::new(ffmpeg)
            .env_remove("DYLD_LIBRARY_PATH")
            .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "320x180", "-r", &fps, "-i", "-"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-shortest"])
            .args(["-c:v", "libx264", "-bf", "2", "-g", "48", "-pix_fmt", "yuv420p", "-colorspace", "bt709"])
            .args(["-color_primaries", "bt709", "-color_trc", "bt709", "-c:a", "aac", "-movflags", "+faststart"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut to = child.stdin.take().unwrap();
        for n in 0..frames as usize {
            let mut picture = vec![40u8; W * H];
            for bit in (0..BITS).filter(|bit| n >> bit & 1 == 1) {
                for y in 40..140 {
                    let row = y * W + 40 + bit * 20;
                    picture[row..row + 20].fill(230);
                }
            }
            to.write_all(&picture).unwrap();
        }
        drop(to);
        assert!(child.wait().unwrap().success(), "ffmpeg wrote the video");
        (path, Film { width: W as u32, height: H as u32, frame_rate: rate, frames, audio: true })
    }
    /// One of these as the cloud lists it.
    pub fn video(film: &Film, strip: Option<pm_cloud_client::wire::reviews::Strip>) -> ReviewVideo {
        let rate = film.frame_rate;
        serde_json::from_value(json!({
            "id": "00000000-0000-4000-8000-000000000001", "number": 1, "state": "ready", "width": film.width, "height": film.height,
            "frameRate": rate, "frames": film.frames, "audio": film.audio, "commit": null, "comp": "main",
            "range": { "start": 0, "end": 0 }, "by": null, "at": "2026-12-31T10:00:00.000Z", "readyAt": null, "video": null,
            "strip": strip, "played": false, "answers": [], "done": [],
        }))
        .unwrap()
    }
    fn has_x264(ffmpeg: &Path) -> bool {
        let said = Command::new(ffmpeg).args(["-hide_banner", "-encoders"]).output();
        said.is_ok_and(|said| String::from_utf8_lossy(&said.stdout).contains("libx264"))
    }
    fn number(pixels: &[[f64; 3]]) -> u32 {
        (0..BITS).map(|bit| u32::from(pixels[90 * W + 50 + bit * 20][1] > 0.3) << bit).sum()
    }
    pub const RATES: [Rate; 5] = [
        Rate { num: 24000, den: 1001 },
        Rate { num: 25, den: 1 },
        Rate { num: 30000, den: 1001 },
        Rate { num: 60, den: 1 },
        Rate { num: 60000, den: 1001 },
    ];
    fn shown(viewer: &Viewer, at: Ticks) -> u32 {
        let begun = Instant::now();
        loop {
            let status = viewer.status();
            if let Some(frame) = status.frame.filter(|frame| frame.time == at && !frame.stand_ins)
                && let Some(pixels) = frame.pixels
            {
                return number(&pixels);
            }
            assert!(begun.elapsed() < Duration::from_secs(20), "{:?} {:?}", status.error, status.layer_failures);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn the_frame_asked_for_is_the_files_own_frame() {
        let dir = tempfile::tempdir().unwrap();
        let engine = EngineService::start(pm_gpu::Gpu::new("film").unwrap()).unwrap();
        for (of, start) in RATES.into_iter().zip([0, 5 * TICKS_PER_SECOND, 0, 7 * TICKS_PER_SECOND, 3 * TICKS_PER_SECOND]) {
            let (file, film) = numbered(dir.path(), of, 200);
            let frames = Frames::new(&film, start).unwrap();
            let reel = reel(&file, &film, &frames).unwrap();
            let viewer = engine.viewer(ViewerConfig {
                snapshot: reel.snapshot,
                composition: COMPOSITION.into(),
                media: reel.media,
                output: Output { width: W as u32, height: H as u32, display: 0, headroom: 1., crop: None },
                #[cfg(target_os = "macos")]
                layer: None,
                rate: frames.rate,
                end: Some(frames.end().get()),
                audio: false,
            }).unwrap();
            for n in [0, 1, 2, 47, 48, 49, 137, 101, 3, 150, 198, 199, 100] {
                viewer.capture_next().unwrap();
                viewer.scrub(frames.begins(n)).unwrap();
                assert_eq!(shown(&viewer, frames.begins(n)), n, "{of:?}");
            }
            // Steps, as the arrows make them.
            for n in 101..106 {
                viewer.capture_next().unwrap();
                viewer.command(TransportCommand::Step { frames: 1 }).unwrap();
                assert_eq!(shown(&viewer, frames.begins(n)), n, "{of:?}");
            }
            viewer.retire();
        }
    }
    #[test]
    fn a_frame_begins_where_the_note_says() {
        for of in RATES {
            let film = Film { width: 16, height: 9, frame_rate: of, frames: 200_000, audio: false };
            let frames = Frames::new(&film, 0).unwrap();
            for n in [0, 1, 1000, 107_892] {
                let at = frames.begins(n);
                assert!((seconds(at) - of.seconds(n)).abs() < 1e-6);
                assert_eq!((frames.at(at), frames.at_seconds(of.seconds(n))), (n, n));
                assert_eq!(frames.at(Ticks::new(at.get() - 1).unwrap_or(Ticks::ZERO)), n.saturating_sub(1));
            }
            assert_eq!(frames.at(Ticks::new(1 << 52).unwrap()), 199_999);
            // From the middle of its composition, wherever that was cut.
            let later = Frames::new(&film, 5 * TICKS_PER_SECOND + 17).unwrap();
            assert!((seconds(later.begins(0)) - 5.).abs() < of.seconds(1));
            assert_eq!((later.at(Ticks::ZERO), later.at(later.begins(40))), (0, 40));
        }
    }
}
