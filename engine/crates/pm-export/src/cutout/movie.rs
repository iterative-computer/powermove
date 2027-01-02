//! The subject cut out of a video: each of its pictures with a mask for its
//! alpha, at the times of the clip that plays it ([`super::played`]). Outside
//! the range asked for one empty frame is held, so a layer that plays the
//! source plays the cutout with nothing but its media changed.
//!
//! What finds the subject, and what reads and writes the pictures, is the
//! system's: `mac::cutout` or [`super::linux`].

use std::cell::Cell;
use std::path::Path;

use pm_media::interpret::Interpretation;

use super::times::{empties, within};
use super::{Cutout, FAST, Mask, NOTHING, Subject, Watch, nothing_found, system};
use crate::Error;
use system::{Finder, Frame, Source, Time, Writer};

/// Cuts the subject out of `source` from `range.0` to `range.1` seconds of the
/// clip that plays it as `interp` says, and writes it to `out`, a file of the
/// kind [`super::KIND`] that must not exist yet. A failed or cancelled cutout
/// leaves no file.
pub fn cut_out(
    source: &Path,
    out: &Path,
    range: (f64, f64),
    subject: Subject,
    interp: &Interpretation,
    watch: &Watch<'_>,
) -> Result<Cutout, Error> {
    let done = write(source, out, range, subject, interp, watch);
    if done.is_err() {
        let _ = std::fs::remove_file(out);
    }
    done
}

/// Where a cutout up to `to` goes empty: when its last picture stops (`end`),
/// or at `to` when that one is held longer. Another at the video's end, as a
/// movie ends a frame (`gap`) after its last sample.
fn tail(end: Time, to: Time, whole: Time, gap: Time) -> [Time; 2] {
    [end.later(to), whole - gap]
}

fn write(
    source: &Path,
    out: &Path,
    range: (f64, f64),
    subject: Subject,
    interp: &Interpretation,
    watch: &Watch<'_>,
) -> Result<Cutout, Error> {
    let stop = watch.stop;
    let source = Source::open(source, interp)?;
    let played = &source.played;
    let whole = played.end;
    let length = played.rate.map_or(whole.seconds(), |rate| played.frames as f64 / rate);
    let (pictures, every) = match played.rate {
        Some(rate) => (length, 1.0 / rate),
        None => (played.pictures, 1.0 / source.rate),
    };
    let (from, to) = within(range, pictures, length, every)
        .ok_or_else(|| Error::InvalidSpec("nothing of the video is in that range".into()))?;
    let subject = source.subject(subject, (from, to), length, stop)?;
    let finder = Finder::new(subject, source.turned)?;
    let mut reader = source.read(played.rate.is_none().then_some((from, to)))?;

    // How far it is, and how much of that one picture is.
    let done = Cell::new(0.0f64);
    let one = match played.rate {
        Some(_) => 1.0 / played.frames.max(1) as f64,
        None => every / (to - from),
    };
    let told = Cell::new(false);
    // How many pictures the subject is looked for in, with those that show at
    // both ends, and in how many it was.
    let shown = ((to - from) * played.rate.unwrap_or(source.rate)).ceil() + 1.0;
    let all = shown / if source.rate > FAST { 2.0 } else { 1.0 };
    let looked = Cell::new(0.0);
    let look = |frame: &Frame| -> Result<Mask, Error> {
        let mask = finder.mask(frame, &|share| {
            (watch.progress)((done.get() + share * one).clamp(0.0, 1.0));
            stop()
        })?;
        looked.set(looked.get() + 1.0);
        if let Some(took) = finder.slow() && !told.replace(true) {
            let left = f64::max(all - looked.get(), 0.0);
            if !(watch.slow)(took.mul_f64(left)) {
                return Err(Error::Cancelled);
            }
        }
        Ok(mask)
    };

    let mut target: Option<Writer<'_>> = None;
    let (mut read, mut frames, mut found, mut covered, mut most) = (0u64, 0u64, 0u64, 0.0, 0.0f64);
    let mut origin = played.origin;
    // When the last picture stops, by how far apart the last two are: decoded
    // samples don't say how long they last.
    let (mut gap, mut end) = (whole, whole);
    let mut before = None;
    let mut last = None;
    // The mask of the last frame that has its own, and the frame after it,
    // waiting for the next one's.
    let mut seen: Option<Mask> = None;
    let mut waiting: Option<(Frame, Time)> = None;
    loop {
        if stop() {
            return Err(Error::Cancelled);
        }
        let more = system::pooled(|| -> Result<bool, Error> {
            let Some((frame, at)) = reader.next()? else {
                if let (Some((frame, at)), Some(writer), Some(mask)) = (waiting.take(), &mut target, &seen) {
                    writer.append(&frame, Some(mask), at, stop)?;
                }
                return Ok(false);
            };
            let number = read as f64;
            read += 1;
            if played.rate.is_some() && number == 0.0 {
                origin = at;
            }
            let mut at = at - origin;
            // One the clip never shows.
            if at.seconds() < -1e-4 {
                return Ok(true);
            }
            if target.is_none() {
                let mut writer = source.write(out, &frame, &finder)?;
                if at.seconds() > 1e-4 {
                    if played.holds_first && from <= 0.0 {
                        at = Time::at(0.0);
                    } else {
                        writer.append(&frame, None, Time::at(0.0), stop)?;
                    }
                }
                target = Some(writer);
            }
            let writer = target.as_mut().expect("made above");
            // Frames told apart by their number are all there, empty or not.
            let inside = played.rate.is_none_or(|rate| (number + 1.0) / rate > from && number / rate <= to);
            if !inside {
                if let (Some((frame, at)), Some(mask)) = (waiting.take(), seen.take()) {
                    writer.append(&frame, Some(&mask), at, stop)?;
                }
                seen = None;
                writer.append(&frame, None, at, stop)?;
            } else if source.rate > FAST && waiting.is_none() && seen.is_some() {
                waiting = Some((frame.clone(), at));
                frames += 1;
            } else {
                let mask = look(&frame)?;
                if let (Some((frame, at)), Some(seen)) = (waiting.take(), &seen) {
                    let mask = match seen.between(&mask) {
                        Some(mask) => mask,
                        None => look(&frame)?,
                    };
                    writer.append(&frame, Some(&mask), at, stop)?;
                }
                writer.append(&frame, Some(&mask), at, stop)?;
                let coverage = mask.coverage();
                covered += coverage;
                most = most.max(coverage);
                found += 1;
                frames += 1;
                seen = Some(mask);
            }
            gap = before.map_or(Time::at(1.0 / source.rate), |b| at - b);
            end = at + gap;
            before = Some(at);
            last = Some(frame);
            let share = match played.rate {
                Some(_) => read as f64 * one,
                None => (end.seconds() - from) / (to - from),
            };
            done.set(share.clamp(0.0, 1.0));
            (watch.progress)(done.get());
            Ok(true)
        })?;
        if !more {
            break;
        }
    }
    let (Some(mut writer), Some(last)) = (target, last) else {
        return Err(Error::InvalidSpec("the video has no pictures in that range".into()));
    };
    let coverage = covered / found.max(1) as f64;
    // One that is only there for a moment is a subject too.
    if most < NOTHING {
        return Err(nothing_found("shot"));
    }
    // The clip holds its last picture for as long as it lasts, and so does
    // the cutout when it has that picture.
    if played.rate.is_none() && to < played.pictures - 1e-3 {
        let tail = tail(end, Time::at(to), whole, gap);
        let drawn = before.map_or(0.0, |at| at.seconds());
        for at in empties(tail.map(|at| (at, at.seconds())), drawn, whole.seconds()) {
            writer.append(&last, None, at, stop)?;
        }
    }
    if stop() {
        return Err(Error::Cancelled);
    }
    writer.finish(whole, stop)?;
    Ok(Cutout { path: out.to_path_buf(), frames, subject, coverage, reading: played.reading })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_picture_stays_cut_out_for_as_long_as_it_was_asked_for() {
        let empty =
            |end, to| tail(Time::at(end), Time::at(to), Time::at(10.0), Time::at(0.1)).map(|t| t.seconds());
        // A screen recording holds its picture from 1 s on; the cut ends at 5 s.
        assert_eq!(empty(1.1, 5.0), [5.0, 9.9]);
        assert_eq!(empty(5.1, 5.05), [5.1, 9.9]);
    }

    /// Cut out a real video: `PM_CUTOUT_IN=clip.mov PM_CUTOUT_OUT=new.mov`,
    /// with `PM_CUTOUT_RANGE=2,4`, `PM_CUTOUT_SUBJECT=object` and an `interpret` in `PM_CUTOUT_AS`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs a video"]
    fn cuts_out_a_video() {
        let path = |name| std::path::PathBuf::from(std::env::var_os(name).expect(name));
        let text = |name| std::env::var(name).ok();
        let range = text("PM_CUTOUT_RANGE").map_or((0.0, f64::INFINITY), |r| {
            let (from, to) = r.split_once(',').unwrap();
            (from.parse().unwrap(), to.parse().unwrap())
        });
        let subject = match text("PM_CUTOUT_SUBJECT").as_deref() {
            Some("person") => Subject::Person,
            Some("object") => Subject::Object,
            _ => Subject::Auto,
        };
        let mut interp = text("PM_CUTOUT_AS")
            .map(|i| Interpretation::from_json(&serde_json::from_str(&i).unwrap()).0)
            .unwrap_or_default();
        interp.clip = pm_media::clip::ClipTiming::of_asset(text("PM_CUTOUT_LEGACY").is_none().then_some(2.0));
        let made = cut_out(&path("PM_CUTOUT_IN"), &path("PM_CUTOUT_OUT"), range, subject, &interp, &Watch::NOBODY);
        println!("{made:?}");
        made.unwrap();
    }
}
