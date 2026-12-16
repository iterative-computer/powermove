//! Posters, frames and skimming strips of the engine's fixtures.
use crate::Test;
use crate::support::{self, fixture, media, pixel};
use pm_storyboard_media::cache::DiskCache;
use pm_storyboard_media::stills::Stills;
use pm_storyboard_media::{Error, Priority};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(15);

pub fn tests() -> Vec<(&'static str, Test)> {
    vec![
        (
            "stills::posters_and_frames_show_their_time",
            Test::Worker(posters_and_frames_show_their_time),
        ),
        (
            "stills::a_strip_spans_the_clip_and_is_kept_on_disk",
            Test::Worker(a_strip_spans_the_clip_and_is_kept_on_disk),
        ),
        (
            "stills::footage_that_cannot_be_pictured_says_why",
            Test::Worker(footage_that_cannot_be_pictured_says_why),
        ),
    ]
}

/// h264-aac.mp4 is 160×90, two seconds: red until 1 s, then green.
fn red(p: [u8; 4]) -> bool {
    p[2] > 200 && p[1] < 80 && p[0] < 60
}

fn green(p: [u8; 4]) -> bool {
    p[1] > 200 && p[2] < 100 && p[0] < 60
}

fn posters_and_frames_show_their_time() {
    let media = media();
    let dir = tempfile::tempdir().unwrap();
    let stills = Stills::new(&media, Some(DiskCache::new(dir.path())));
    let clip = fixture("h264-aac.mp4");
    let poster = stills
        .poster(&clip, 0.5, 100., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    assert_eq!(poster.picture.size(), (128, 72));
    assert_eq!(poster.time, 0.5);
    let p = pixel(&media, &poster.picture, 64, 36);
    assert!(red(p), "{p:?}");
    let kept = std::fs::read_dir(dir.path().join("posters"))
        .unwrap()
        .count();
    assert_eq!(kept, 1, "the poster is kept on disk");
    let again = Stills::new(&media, Some(DiskCache::new(dir.path())))
        .poster(&clip, 0.5, 100., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    assert_eq!(again.picture.size(), (128, 72));
    let p = pixel(&media, &again.picture, 64, 36);
    assert!(red(p), "from the disk cache: {p:?}");
    let frame = stills
        .frame(&clip, 1.5, 100., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    assert!((frame.time - 1.5).abs() < 0.04, "{}", frame.time);
    let p = pixel(&media, &frame.picture, 64, 36);
    assert!(green(p), "{p:?}");
}

fn a_strip_spans_the_clip_and_is_kept_on_disk() {
    let media = media();
    let dir = tempfile::tempdir().unwrap();
    let stills = Stills::new(&media, Some(DiskCache::new(dir.path())));
    let clip = fixture("h264-aac.mp4");
    let strip = stills
        .strip(&clip, 8, 100., Priority::Visible, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    assert!((strip.duration - 2.).abs() < 0.05, "{}", strip.duration);
    assert_eq!(strip.frames.len(), 8);
    let times: Vec<f64> = strip.frames.iter().map(|f| f.time).collect();
    assert!(
        times.windows(2).all(|w| w[1] >= w[0]),
        "in order: {times:?}"
    );
    assert!(
        times.iter().all(|t| (0. ..2.).contains(t)),
        "within the clip: {times:?}"
    );
    assert!(strip.frames.iter().all(|f| f.picture.size() == (128, 72)));
    let first = pixel(&media, &strip.at(0.).unwrap().picture, 64, 36);
    let last = pixel(&media, &strip.at(1.).unwrap().picture, 64, 36);
    assert!(red(first), "red at the start: {first:?}");
    assert!(green(last), "green at the end: {last:?}");
    let cached = Stills::new(&media, Some(DiskCache::new(dir.path())))
        .strip(&clip, 8, 100., Priority::Visible, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    assert_eq!(
        cached.frames.iter().map(|f| f.time).collect::<Vec<_>>(),
        times,
        "the same frames from disk"
    );
    assert!(cached.frames.iter().all(|f| f.picture.size() == (128, 72)));
    let last = pixel(&media, &cached.at(1.).unwrap().picture, 64, 36);
    assert!(green(last), "{last:?}");
}

fn footage_that_cannot_be_pictured_says_why() {
    let media = media();
    let stills = Stills::new(&media, None);
    let missing = support::scratch().join("gone.mov");
    let error = stills
        .poster(&missing, 0., 100., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap_err();
    assert_eq!(error, Error::Missing(missing));
    let audio = fixture("tone.m4a");
    let error = stills
        .strip(&audio, 4, 100., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap_err();
    assert_eq!(error, Error::NoVideo(audio));
}
