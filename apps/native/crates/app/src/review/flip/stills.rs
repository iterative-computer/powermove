//! Small pictures of a client's video: the poster and the sheet of small
//! frames that were sent with it, to stand in until the video is on this Mac,
//! and the pictures of the notes' frames, which this Mac makes from it.
use super::{Controller, Frames, film, files};
use gpui::Context;
use pm_cloud_client::{Cloud, Error, wire::{Uuid, reviews::{May, NoteState, ReviewVideo}}};
use pm_protocol::common::Ticks;
use std::{fs, path::{Path, PathBuf}, sync::atomic::Ordering, time::{Duration, Instant}};

/// How wide a note's picture is at most.
const WIDTH: u32 = 1280;

/// The part of a picture that is meant: where it begins, and its size, 0 to 1
/// from its top left corner.
pub(super) type Part = [f64; 4];
pub(super) struct Small {
    poster: Option<PathBuf>,
    strip: Option<PathBuf>,
}
impl Small {
    pub fn any(&self) -> bool {
        self.poster.is_some() || self.strip.is_some()
    }
    /// The nearest there is to `frame`: the first one is the poster, which is
    /// larger.
    pub fn of(&self, video: &ReviewVideo, frame: u32) -> Option<(PathBuf, Part)> {
        const WHOLE: Part = [0., 0., 1., 1.];
        let poster = || self.poster.clone().map(|poster| (poster, WHOLE));
        let strip = || {
            let (file, strip) = (self.strip.clone()?, video.strip.filter(|strip| strip.every > 0 && strip.columns > 0 && strip.count > 0)?);
            let n = (frame / strip.every).min(strip.count - 1);
            let rows = strip.count.div_ceil(strip.columns);
            let columns = strip.columns.min(strip.count);
            let (w, h) = (1. / f64::from(columns), 1. / f64::from(rows));
            Some((file, [f64::from(n % strip.columns) * w, f64::from(n / strip.columns) * h, w, h]))
        };
        if frame == 0 { poster().or_else(strip) } else { strip().or_else(poster) }
    }
}
fn place(profile: &Path, video: &Uuid, which: &str) -> PathBuf {
    files::folder(profile).join(format!("{video}.{which}.jpg"))
}
/// Those that are on this Mac.
pub(super) fn kept(profile: &Path, video: &ReviewVideo) -> Small {
    let kept = |which| Some(place(profile, &video.id, which)).filter(|file| file.is_file());
    Small { poster: kept("poster"), strip: kept("strip").filter(|_| video.strip.is_some()) }
}
/// The same, with the ones that aren't here fetched. A picture that can't be
/// had is left out: something else stands in, or nothing does.
pub(super) fn small(cloud: &Cloud, profile: &Path, review: &Uuid, video: &ReviewVideo) -> Small {
    let have = kept(profile, video);
    let fetch = |which: &str, get: &dyn Fn() -> Result<Vec<u8>, Error>| {
        let picture = get().ok().filter(|picture| !picture.is_empty())?;
        let to = place(profile, &video.id, which);
        fs::create_dir_all(to.parent()?).ok()?;
        // Whole or not at all, for whoever reads it meanwhile.
        let part = to.with_extension(format!("{:x}.part", std::ptr::from_ref(&picture) as usize));
        fs::write(&part, picture).and_then(|()| fs::rename(&part, &to)).ok()?;
        Some(to)
    };
    Small {
        poster: have.poster.or_else(|| fetch("poster", &|| cloud.poster(review, &video.id))),
        strip: have.strip.or_else(|| video.strip.and_then(|_| fetch("strip", &|| cloud.strip(review, &video.id)))),
    }
}

/// Makes the pictures of this video's notes that have none, once for a turn,
/// while it rests.
pub(super) fn due(v: &mut Controller, cx: &mut Context<Controller>) {
    let (Some(on), Some(screen)) = (&v.flip.on, &v.flip.screen) else { return };
    let (Some(frames), Some(file)) = (on.frames, &on.video.video) else { return };
    if on.review.may != May::Send || v.flip.stills.as_ref() == Some(&on.video.id) {
        return;
    }
    let Some(held) = files::hold(&v.profile, &file.sha256) else { return };
    let (engine, playing, stop) = (v.engine.clone(), screen.viewer.clone(), on.stop.clone());
    let (review, video) = (on.review.id.clone(), on.video.clone());
    v.flip.stills = Some(on.video.id.clone());
    crate::collab::run(cx, move |cloud| {
        let without = |note: &pm_cloud_client::wire::reviews::ReviewNote| {
            (note.video_id == video.id && !note.still && note.state != NoteState::Dismissed).then_some((note.id.clone(), note.frame?))
        };
        let notes: Vec<_> = cloud.review_notes(&review)?.iter().filter_map(without).collect();
        if notes.is_empty() {
            return Ok(());
        }
        let here = |why: anyhow::Error| Error::Here(why.to_string());
        let viewer = film::unseen(&engine, &video, &frames, &held).map_err(here)?;
        for (note, frame) in notes {
            while playing.desired_playing() && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
            }
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Stopped);
            }
            let picture = still(&viewer, &frames, frame).map_err(here)?;
            match cloud.set_note_still(&review, &note, picture) {
                Err(why) if why.passes() => return Err(why),
                _ => {}
            }
        }
        Ok(())
    }, |made, _| {
        if let Err(why) = made && !matches!(why, Error::Stopped | Error::SignedOut) {
            eprintln!("[review] a note's picture wasn't made: {why:?}");
        }
    });
}
/// One frame as a JPEG.
fn still(viewer: &film::Unseen, frames: &Frames, frame: u32) -> anyhow::Result<Vec<u8>> {
    let at: Ticks = frames.begins(frame);
    viewer.scrub(at)?;
    let begun = Instant::now();
    let picture = loop {
        if let Some(picture) = viewer.status().settled_picture.filter(|picture| picture.time == at) {
            break picture;
        }
        anyhow::ensure!(begun.elapsed() < Duration::from_secs(20), "frame {frame} wasn't drawn");
        std::thread::sleep(Duration::from_millis(4));
    };
    let (w, h, rgba) = picture.srgb8(WIDTH).ok_or_else(|| anyhow::anyhow!("an empty picture"))?;
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut jpeg = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88).encode(&rgb, w, h, image::ExtendedColorType::Rgb8)?;
    Ok(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::wire::reviews::{Rate, Strip};
    use pm_engine_service::EngineService;

    #[test]
    fn the_small_frame_is_the_one_before_or_at_it() {
        let film = pm_cloud_client::wire::reviews::Film { width: 1920, height: 1080, frame_rate: Rate { num: 25, den: 1 }, frames: 300, audio: false };
        let strip = Strip { every: 25, columns: 10, count: 12, width: 160, height: 90 };
        let video = film::tests::video(&film, Some(strip));
        let both = Small { poster: Some("p".into()), strip: Some("s".into()) };
        assert_eq!(both.of(&video, 0), Some(("p".into(), [0., 0., 1., 1.])));
        assert_eq!(both.of(&video, 24), Some(("s".into(), [0., 0., 0.1, 0.5])));
        assert_eq!(both.of(&video, 26), Some(("s".into(), [0.1, 0., 0.1, 0.5])));
        assert_eq!(both.of(&video, 299), Some(("s".into(), [0.1, 0.5, 0.1, 0.5])));
        let poster = Small { poster: Some("p".into()), strip: None };
        assert_eq!(poster.of(&video, 200), Some(("p".into(), [0., 0., 1., 1.])));
        assert_eq!(Small { poster: None, strip: None }.of(&video, 0), None);
    }
    #[test]
    fn a_notes_picture_is_its_own_frame() {
        let dir = tempfile::tempdir().unwrap();
        let engine = EngineService::start(pm_gpu::Gpu::new("stills").unwrap()).unwrap();
        let (file, film) = film::tests::numbered(dir.path(), Rate { num: 30000, den: 1001 }, 120);
        let video = film::tests::video(&film, None);
        let frames = Frames::of(&video).unwrap();
        let viewer = film::unseen(&engine, &video, &frames, &files::held(file)).unwrap();
        for n in [0, 77, 119, 30] {
            let jpeg = still(&viewer, &frames, n).unwrap();
            let picture = image::load_from_memory(&jpeg).unwrap().to_rgb8();
            assert_eq!((picture.width(), picture.height()), (film.width, film.height));
            let read = (0..film::tests::BITS as u32).map(|bit| u32::from(picture.get_pixel(50 + bit * 20, 90)[1] > 130) << bit).sum::<u32>();
            assert_eq!(read, n);
        }
    }
}
