//! How the project plays the video a cutout is made of, so the cutout plays
//! the same: where its time 0 is, how long it lasts, and what its codes mean.

use pm_media::clip::{ClipTiming, Span, Stamp};
use pm_media::interpret::{Interpretation, resolve_video};
use pm_media::probe::{CleanAperture, FieldOrder, MediaProbe, color};
use pm_protocol::color::{AlphaMode, MatrixCoefficients, Range};

use super::system::Time;
use super::{Reading, fail};
use crate::Error;

pub(crate) struct Played {
    /// The file's time at the clip's 0.
    pub origin: Time,
    /// The file's time of its first picture. AVFoundation makes up a blank
    /// one before it when the sound starts first.
    #[cfg(target_os = "macos")]
    pub first: Time,
    /// Clip seconds at which the last picture stops.
    pub pictures: f64,
    /// Clip time at which the clip ends, its sound included.
    pub end: Time,
    /// The first picture shows before its own time.
    pub holds_first: bool,
    /// Frame n shows at n / rate, whatever its time in the file.
    pub rate: Option<f64>,
    pub frames: usize,
    /// The video's own alpha shows.
    pub alpha: bool,
    /// The file holds R′G′B′.
    pub rgb: bool,
    /// Primaries, transfer and matrix as H.273 codes.
    pub codes: [u8; 3],
    pub aspect: (i64, i64),
    pub aperture: Option<CleanAperture>,
    pub reading: Reading,
}

impl Played {
    pub fn of(probed: &MediaProbe, interp: &Interpretation) -> Result<Self, Error> {
        let video = probed.video.as_ref().ok_or_else(|| fail("reading the video", "it has no picture"))?;
        let file = video.color.interpreted;
        let rgb = video.codec.is_rgb();
        let read = resolve_video(video, interp);
        if !rgb && file.range == Range::Full && interp.range == Some(Range::Limited) {
            return Err(Error::InvalidSpec(
                "a cutout can’t keep the Range chosen for it in Interpret Footage".into(),
            ));
        }
        let alpha = video.alpha.is_some() && read.alpha.value != AlphaMode::Opaque;
        if alpha && read.alpha.value != AlphaMode::Straight {
            return Err(Error::InvalidSpec("video with premultiplied alpha can’t be cut out yet".into()));
        }

        let at = |pts| Stamp { pts, timebase: video.timebase };
        let (origin, end) = match interp.clip {
            ClipTiming::Presentation => {
                let span = Span::of(probed);
                (span.origin, span.end)
            }
            // Its times are the file's, less the gap an edit left.
            ClipTiming::Legacy => (at(video.head_gap), Span::legacy_end(probed).map(|end| {
                let gap = at(video.head_gap).in_units(rational(end.timebase));
                Stamp { pts: end.pts + gap, ..end }
            })),
        };
        let pictures = at(video.end_pts);
        let end = end.filter(|end| end.seconds() > pictures.seconds()).unwrap_or(pictures);
        let start = Time::of(origin);

        let tagged = color::video_reading(&video.color.tagged, video.width, video.height);
        // Powermove 1's reading of a file without a matrix of its own.
        let matrix = match interp.file_color(&video.color, &video.codec.codec, false).matrix {
            _ if video.color.tagged.matrix.is_some() => tagged.matrix,
            MatrixCoefficients::Bt601 => 6,
            MatrixCoefficients::Bt709 => 1,
            _ => tagged.matrix,
        };
        Ok(Self {
            origin: start,
            #[cfg(target_os = "macos")]
            first: Time::of(at(video.start_pts)),
            pictures: pictures.seconds() - origin.seconds(),
            end: Time::of(end) - start,
            holds_first: interp.clip == ClipTiming::Legacy,
            rate: read.conformed().map(|r| r.num() as f64 / r.den() as f64),
            frames: video.frames,
            alpha,
            rgb,
            codes: [tagged.primaries, tagged.transfer, matrix],
            aspect: video.pixel_aspect,
            aperture: video.clean_aperture.filter(|_| interp.clean_aperture == Some(true)),
            reading: Reading {
                // The cutout holds limited Y′CbCr whatever the file holds.
                dropped: match (rgb, file.range) {
                    (true, _) => &["matrix", "range", "siting"],
                    (_, Range::Full) => &["range"],
                    _ => &[],
                },
                field_order: match video.fields.order {
                    FieldOrder::TopFirst => Some("topFirst"),
                    FieldOrder::BottomFirst => Some("bottomFirst"),
                    _ => None,
                },
            },
        })
    }
}

fn rational(timebase: [i64; 2]) -> pm_time::Rational {
    pm_time::Rational::new(timebase[0], timebase[1].max(1)).unwrap_or(pm_time::Rational::new(1, 90_000).expect("valid"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn played(name: &str, interpret: serde_json::Value) -> Result<Played, Error> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name);
        let mut interp = Interpretation::from_json(&interpret).0;
        interp.clip = ClipTiming::Presentation;
        Played::of(&pm_media::probe::probe(&path).unwrap().probe, &interp)
    }

    #[test]
    fn a_cutout_follows_how_its_source_is_played() {
        let plain = played("h264-aac.mov", serde_json::json!({})).unwrap();
        assert!(plain.rate.is_none() && !plain.holds_first && !plain.alpha);
        assert_eq!(plain.reading, Reading::default());
        assert!(plain.pictures > 0.0 && plain.end.seconds() >= plain.pictures);
        let slow = played("h264-aac.mov", serde_json::json!({"frameRate":12})).unwrap();
        assert_eq!(slow.rate, Some(12.0));
    }

    #[test]
    fn a_videos_own_alpha_shows_unless_it_is_ignored() {
        let alpha = |interpret| played("prores4444-alpha.mov", interpret);
        assert!(alpha(serde_json::json!({})).unwrap().alpha);
        assert!(!alpha(serde_json::json!({"alpha":"ignore"})).unwrap().alpha);
        assert!(alpha(serde_json::json!({"alpha":"premultiplied"})).is_err());
    }
}
