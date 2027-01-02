//! How the project plays the video a cutout is made of, so the cutout plays
//! the same: where its time 0 is, how long it lasts, and what its codes mean.

use std::path::Path;

use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::CMTime;
use objc2_core_video::*;
use pm_media::clip::{ClipTiming, Span, Stamp};
use pm_media::interpret::{Interpretation, resolve_video};
use pm_media::probe::{CleanAperture, FieldOrder, color, probe};
use pm_protocol::color::{AlphaMode, MatrixCoefficients, Range};

use super::{Dict, Reading, av, fail};
use crate::Error;
use objc2_av_foundation::*;
use objc2_foundation::{NSDictionary, NSString};
use objc2::{rc::Retained, runtime::AnyObject};

pub(super) struct Played {
    /// The number of the track that plays, in a file that numbers them.
    pub track: Option<i32>,
    /// The file's time at the clip's 0.
    pub origin: CMTime,
    /// The file's time of its first picture. AVFoundation makes up a blank
    /// one before it when the sound starts first.
    pub first: CMTime,
    /// Clip seconds at which the last picture stops.
    pub pictures: f64,
    /// Clip time at which the clip ends, its sound included.
    pub end: CMTime,
    /// The first picture shows before its own time.
    pub holds_first: bool,
    /// Frame n shows at n / rate, whatever its time in the file.
    pub rate: Option<f64>,
    pub frames: usize,
    /// The video's own alpha shows.
    pub alpha: bool,
    /// Primaries, transfer and matrix, as the encoder takes them.
    tags: Option<[CFRetained<CFString>; 3]>,
    aspect: (i64, i64),
    aperture: Option<CleanAperture>,
    pub reading: Reading,
}

fn time(at: Stamp) -> CMTime {
    match (at.pts.checked_mul(at.timebase[0]), i32::try_from(at.timebase[1])) {
        (Some(value), Ok(scale)) if scale > 0 => unsafe { CMTime::new(value, scale) },
        _ => unsafe { CMTime::with_seconds(at.seconds(), 90_000) },
    }
}

impl Played {
    pub fn of(source: &Path, interp: &Interpretation) -> Result<Self, Error> {
        let unread = |e: &dyn std::fmt::Display| fail("reading the video", e);
        let probed = probe(source).map_err(|e| unread(&e))?.probe;
        let video = probed.video.as_ref().ok_or_else(|| unread(&"it has no picture"))?;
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
                let span = Span::of(&probed);
                (span.origin, span.end)
            }
            // Its times are the file's, less the gap an edit left.
            ClipTiming::Legacy => (at(video.head_gap), Span::legacy_end(&probed).map(|end| {
                let gap = at(video.head_gap).in_units(rational(end.timebase));
                Stamp { pts: end.pts + gap, ..end }
            })),
        };
        let pictures = at(video.end_pts);
        let end = end.filter(|end| end.seconds() > pictures.seconds()).unwrap_or(pictures);
        let start = time(origin);

        let tagged = color::video_reading(&video.color.tagged, video.width, video.height);
        // Powermove 1's reading of a file without a matrix of its own.
        let matrix = match interp.file_color(&video.color, &video.codec.codec, false).matrix {
            _ if video.color.tagged.matrix.is_some() => tagged.matrix,
            MatrixCoefficients::Bt601 => 6,
            MatrixCoefficients::Bt709 => 1,
            _ => tagged.matrix,
        };
        let tags = (!rgb)
            .then(|| {
                Some([
                    CVColorPrimariesGetStringForIntegerCodePoint(tagged.primaries.into())?,
                    CVTransferFunctionGetStringForIntegerCodePoint(tagged.transfer.into())?,
                    CVYCbCrMatrixGetStringForIntegerCodePoint(matrix.into())?,
                ])
            })
            .flatten();
        let stream = probed.video_stream.and_then(|v| probed.streams.get(v));
        Ok(Self {
            track: stream.and_then(|s| i32::try_from(s.id).ok()),
            origin: start,
            first: time(at(video.start_pts)),
            pictures: pictures.seconds() - origin.seconds(),
            end: unsafe { time(end).subtract(start) },
            holds_first: interp.clip == ClipTiming::Legacy,
            rate: read.conformed().map(|r| r.num() as f64 / r.den() as f64),
            frames: video.frames,
            alpha,
            tags,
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

    /// Says on a frame of the cutout what its codes mean.
    pub fn tag(&self, frame: &super::PixelBuffer) {
        let Some([primaries, transfer, matrix]) = &self.tags else {
            return;
        };
        let keys = unsafe {
            [kCVImageBufferColorPrimariesKey, kCVImageBufferTransferFunctionKey, kCVImageBufferYCbCrMatrixKey]
        };
        for (key, value) in keys.into_iter().zip([primaries, transfer, matrix]) {
            frame.attach(key, value.as_ref());
        }
    }

    /// The writer's settings for the shape of the picture.
    pub fn shape(&self, settings: Dict) -> Dict {
        let mut settings = settings;
        let all = |pairs: &[(&'static NSString, i64)]| -> Retained<NSDictionary<NSString, AnyObject>> {
            pairs.iter().fold(Dict::new(), |d, &(key, v)| d.i64(key, v)).build()
        };
        unsafe {
            if self.aspect.0 != self.aspect.1 {
                let aspect = all(&[
                    (av(AVVideoPixelAspectRatioHorizontalSpacingKey), self.aspect.0),
                    (av(AVVideoPixelAspectRatioVerticalSpacingKey), self.aspect.1),
                ]);
                settings = settings.obj(av(AVVideoPixelAspectRatioKey), &aspect);
            }
            if let Some(clean) = &self.aperture {
                let clean = all(&[
                    (av(AVVideoCleanApertureWidthKey), clean.width.round() as i64),
                    (av(AVVideoCleanApertureHeightKey), clean.height.round() as i64),
                    (av(AVVideoCleanApertureHorizontalOffsetKey), clean.horizontal_offset.round() as i64),
                    (av(AVVideoCleanApertureVerticalOffsetKey), clean.vertical_offset.round() as i64),
                ]);
                settings = settings.obj(av(AVVideoCleanApertureKey), &clean);
            }
        }
        settings
    }
}

fn rational(timebase: [i64; 2]) -> pm_time::Rational {
    pm_time::Rational::new(timebase[0], timebase[1].max(1)).unwrap_or(pm_time::Rational::new(1, 90_000).expect("valid"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(name: &str, interpret: serde_json::Value) -> Result<Played, Error> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name);
        let mut interp = Interpretation::from_json(&interpret).0;
        interp.clip = ClipTiming::Presentation;
        Played::of(&path, &interp)
    }

    #[test]
    fn a_cutout_follows_how_its_source_is_played() {
        let plain = played("h264-aac.mov", serde_json::json!({})).unwrap();
        assert!(plain.rate.is_none() && !plain.holds_first && !plain.alpha);
        assert_eq!(plain.reading, Reading::default());
        assert!(plain.pictures > 0.0 && unsafe { plain.end.seconds() } >= plain.pictures);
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
