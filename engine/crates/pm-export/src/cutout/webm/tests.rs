//! A cutout beside the video it was made of, both read as the app reads
//! them. The finder is made up: the left half of the upright picture is the
//! subject, when that is bright enough.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use pm_media::clip::ClipTiming;
use pm_media::decode::DecodePurpose;
use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::frame::DecodedFrame;
use pm_media::interpret::Interpretation;
use pm_time::TICKS_PER_SECOND;

use crate::Error;
use crate::movie::tests::Scratch;
use crate::cutout::{Cutout, Found, SIDE, Subject, Watch, cut_out, set_finder};

fn finder() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        set_finder(|| {
            Ok(Box::new(|picture, step| {
                assert_eq!(picture.len(), SIDE * SIDE * 3);
                if step(0.5) {
                    return Ok(None);
                }
                let seen = picture.iter().any(|&v| v > 0.2);
                let mask = (0..SIDE * SIDE).map(|i| if seen && i % SIDE < SIDE / 2 { 255 } else { 0 }).collect();
                Ok(Some(Found { mask, slow: Some(std::time::Duration::from_secs(1)) }))
            }))
        });
    });
}

fn fixture(name: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
}

struct Movie {
    source: Arc<MediaSource>,
    service: DecodeService,
}

impl Movie {
    fn open(path: &std::path::Path) -> Self {
        Self { source: MediaSource::open(path).unwrap(), service: DecodeService::new(ServiceConfig::default()) }
    }

    fn frame(&self, n: usize) -> DecodedFrame {
        self.service.session(&self.source, 0, DecodePurpose::Export).unwrap().frame(n).unwrap()
    }

    /// Component `part` of frame `n` at `x`, `y` of the picture, 0 to 1 over its codes.
    fn at(&self, n: usize, part: usize, x: f64, y: f64) -> f64 {
        let frame = self.frame(n);
        frame
            .with_planes(|planes| {
                let part = super::components(frame.format.layout, planes).unwrap()[part];
                let code = unsafe { part.code((x * part.w as f64) as usize, (y * part.h as f64) as usize) };
                f64::from(code) / f64::from((1u32 << frame.format.bits) - 1)
            })
            .unwrap()
    }
}

fn interp(json: serde_json::Value, clip: ClipTiming) -> Interpretation {
    let mut interp = Interpretation::from_json(&json).0;
    interp.clip = clip;
    interp
}

/// `name` is the test's own: they run side by side.
fn cut(name: &str, source: &std::path::Path, range: (f64, f64), interp: &Interpretation) -> (Scratch, PathBuf, Cutout) {
    finder();
    let folder = Scratch::new(name);
    let out = folder.0.join("cutout.webm");
    let made = cut_out(source, &out, range, Subject::Auto, interp, &Watch::NOBODY).unwrap();
    (folder, out, made)
}

#[test]
fn a_cutout_plays_beside_its_source_picture_for_picture() {
    for (name, clip) in [
        ("h264-aac.mov", ClipTiming::Presentation),
        ("h264-aac.mov", ClipTiming::Legacy),
        ("hevc.mov", ClipTiming::Presentation),
        ("vp9-opus.webm", ClipTiming::Presentation),
    ] {
        let (_folder, out, made) = cut("cutout-beside", &fixture(name), (0.2, 0.5), &interp(serde_json::json!({}), clip));
        assert_eq!(made.subject, Subject::Object);
        assert!((made.coverage - 0.5).abs() < 1e-3);
        let (source, cutout) = (Movie::open(&fixture(name)), Movie::open(&out));
        let long = [source.source.duration_as(clip), cutout.source.duration()].map(pm_time::seconds_from_ticks);
        assert!((long[0] - long[1]).abs() < 2e-5, "{name} {clip:?}: {long:?}");
        let file = std::fs::read(&out).unwrap();
        let words = file.windows(super::LONG.len()).position(|bytes| bytes == super::LONG).unwrap() + super::LONG.len();
        let words = std::str::from_utf8(&file[words..words + 18]).unwrap();
        let said: f64 = words.split(':').fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().unwrap());
        assert!((said - long[1]).abs() < 2e-5, "{name}: {words}");
        let every = TICKS_PER_SECOND / 240;
        for t in (TICKS_PER_SECOND / 4..TICKS_PER_SECOND * 9 / 20).step_by(every as usize) {
            let (Some(was), Some(is)) = (source.source.select_as(clip, t), cutout.source.select(t)) else {
                panic!("{name}: nothing at {t}");
            };
            let (x, y) = (0.25, 0.25);
            assert!((source.at(was, 0, x, y) - cutout.at(is, 0, x, y)).abs() < 0.03, "{name}: another picture at {t}");
            let started = |movie: &Movie, pts: &[i64], n: usize| pm_media::time::ticks_of(pts[n], movie.source.index.timebase);
            let early = started(&source, source.source.clip_pts(clip), was) - started(&cutout, &cutout.source.pts, is);
            assert!((-TICKS_PER_SECOND / 100_000..=TICKS_PER_SECOND / 1_900).contains(&early), "{name} at {t}: {early}");
            assert!(cutout.at(is, 3, 0.25, 0.5) > 0.99 && cutout.at(is, 3, 0.75, 0.5) < 0.01, "{name}");
        }
        // Nothing shows before and after.
        for t in [0, cutout.source.duration() - 1] {
            let n = cutout.source.select(t).unwrap();
            assert!(cutout.at(n, 3, 0.25, 0.5) < 0.01, "{name} at {t}");
        }
    }
}

#[test]
fn a_deep_source_keeps_its_ten_bits_and_its_own_alpha() {
    let (_folder, out, _) = cut("cutout-deep", &fixture("prores422.mov"), (0.0, 9.0), &interp(serde_json::json!({}), ClipTiming::Presentation));
    let (source, cutout) = (Movie::open(&fixture("prores422.mov")), Movie::open(&out));
    let format = cutout.frame(0).format;
    assert_eq!((format.bits, format.alpha_bits, format.log2_chroma_w, format.log2_chroma_h), (10, 10, 1, 0));
    assert_eq!(source.source.pts.len(), cutout.source.pts.len());
    for part in 0..3 {
        assert!((source.at(1, part, 0.3, 0.3) - cutout.at(1, part, 0.3, 0.3)).abs() < 0.02);
    }

    let name = "prores4444-alpha.mov";
    let (_folder, out, _) = cut("cutout-alpha", &fixture(name), (0.0, 9.0), &interp(serde_json::json!({}), ClipTiming::Presentation));
    let (source, cutout) = (Movie::open(&fixture(name)), Movie::open(&out));
    for (x, y) in [(0.1, 0.1), (0.3, 0.5), (0.45, 0.9), (0.8, 0.5)] {
        let want = if x < 0.5 { source.at(0, 3, x, y) } else { 0.0 };
        assert!((cutout.at(0, 3, x, y) - want).abs() < 0.02, "{x} {y}");
    }
}

/// A phone's video is stored on its side.
#[test]
fn a_turned_video_is_cut_out_upright_and_stays_turned() {
    let mut bytes = std::fs::read(fixture("h264-aac.mov")).unwrap();
    // The video track's matrix: a, b, u, c, d, v, x, y, w after the header's other fields.
    let at = bytes.windows(4).enumerate().filter(|(_, b)| b == b"tkhd").map(|(i, _)| i).collect::<Vec<_>>();
    let track = at.into_iter().find(|&i| bytes[i + 4 + 76..i + 4 + 78] != [0, 0]).unwrap();
    for (i, v) in [0i32, 0x10000, 0, -0x10000, 0, 0].into_iter().enumerate() {
        bytes[track + 4 + 40 + i * 4..][..4].copy_from_slice(&v.to_be_bytes());
    }
    let folder = Scratch::new("cutout-turned-source");
    let path = folder.0.join("turned.mov");
    std::fs::write(&path, bytes).unwrap();
    let (_folder, out, _) = cut("cutout-turned", &path, (0.0, 9.0), &interp(serde_json::json!({}), ClipTiming::Presentation));
    let (source, cutout) = (Movie::open(&path), Movie::open(&out));
    let turn = |movie: &Movie| movie.source.probe.video.as_ref().unwrap().rotation.unwrap_or(0.0).round();
    assert_eq!((turn(&source), turn(&cutout)), (-90.0, -90.0));
    // Its left, a quarter turn clockwise, is stored at the bottom.
    assert!(cutout.at(0, 3, 0.5, 0.75) > 0.99 && cutout.at(0, 3, 0.5, 0.25) < 0.01);
}

#[test]
fn a_video_played_at_another_rate_keeps_every_picture() {
    let (_folder, out, _) =
        cut("cutout-rate", &fixture("h264-aac.mov"), (0.5, 1.0), &interp(serde_json::json!({"frameRate":12}), ClipTiming::Presentation));
    let (source, cutout) = (Movie::open(&fixture("h264-aac.mov")), Movie::open(&out));
    assert_eq!(source.source.pts.len(), cutout.source.pts.len());
    let shown = (0..cutout.source.pts.len()).filter(|&n| cutout.at(n, 3, 0.25, 0.5) > 0.5).collect::<Vec<_>>();
    assert_eq!(shown, (6..=12).filter(|&n| n < cutout.source.pts.len()).collect::<Vec<_>>());
}

#[test]
fn a_cutout_starts_over_at_least_every_thirty_pictures() {
    let (_folder, out, _) = cut("cutout-keys", &fixture("h264-aac.mov"), (0.0, 9.0), &interp(serde_json::json!({}), ClipTiming::Presentation));
    let index = MediaSource::open(&out).unwrap().index.clone();
    let mut since = 0;
    for sample in &index.samples {
        since = if sample.key { 0 } else { since + 1 };
        assert!(since < 30);
    }
}

#[test]
fn a_cancelled_or_empty_cutout_leaves_no_file() {
    finder();
    let folder = Scratch::new("cutout-none");
    let out = folder.0.join("cutout.webm");
    let run = |watch: &Watch<'_>| {
        let made = cut_out(&fixture("h264-aac.mov"), &out, (0.0, 9.0), Subject::Person, &Interpretation::default(), watch);
        assert!(!out.exists());
        made.unwrap_err()
    };
    // In the middle of a picture.
    let share = Cell::new(0.0);
    let stopped = run(&Watch { progress: &|p| share.set(p), stop: &|| share.get() > 0.0, ..Watch::NOBODY });
    assert!(matches!(stopped, Error::Cancelled) && share.get() > 0.0);
    // Told how long it takes.
    let told = Cell::new(0);
    let declined = run(&Watch { slow: &|_| { told.set(told.get() + 1); false }, ..Watch::NOBODY });
    assert!(matches!(declined, Error::Cancelled) && told.get() == 1);
}
