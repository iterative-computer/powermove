//! The video's first frame, and a sheet of small ones for the page's
//! timeline, both from the finished file.
use image::{DynamicImage, ImageEncoder as _, RgbaImage, codecs::jpeg::JpegEncoder, imageops};
use pm_cloud_client::wire::reviews::{Film, Strip};
use pm_compat_runner::video::Video;
use std::path::Path;

/// The wire's `REVIEW_LIMITS.pictureBytes`.
const BYTES: usize = 4 << 20;
const MOST: u32 = 200;
const COLUMNS: u32 = 20;
/// The long side of a small one.
const SIDE: f64 = 160.;

/// One for every so many frames: four a second, or as many as there is room
/// for, which are then whole seconds apart, where the keyframes are.
fn strip(film: &Film) -> Strip {
    let fps = f64::from(film.frame_rate.num) / f64::from(film.frame_rate.den);
    let second = (fps.round() as u32).max(1);
    let every = match (second / 4).max(1) {
        close if film.frames.div_ceil(close) <= MOST => close,
        _ => film.frames.div_ceil(MOST).next_multiple_of(second),
    };
    let scale = SIDE / f64::from(film.width.max(film.height));
    let side = |of: u32| ((f64::from(of) * scale).round() as u32).max(16);
    let count = film.frames.div_ceil(every);
    Strip { every, columns: count.min(COLUMNS), count, width: side(film.width), height: side(film.height) }
}
fn jpeg(picture: RgbaImage) -> Result<Vec<u8>, String> {
    let picture = DynamicImage::ImageRgba8(picture).into_rgb8();
    for quality in [88, 75, 55] {
        let mut bytes = vec![];
        JpegEncoder::new_with_quality(&mut bytes, quality)
            .write_image(&picture, picture.width(), picture.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        if bytes.len() <= BYTES {
            return Ok(bytes);
        }
    }
    Err("Its picture is too large.".into())
}
/// The poster, and the strip with its measures. `goes_on` is asked between.
pub fn of(file: &Path, film: &Film, goes_on: impl Fn() -> bool) -> Result<(Vec<u8>, (Strip, Vec<u8>)), String> {
    let open = |side| Video::open_within(file, side).map_err(|e| e.to_string());
    let frame = |video: &Video, at: u32| {
        // In the middle of it, where no rounding turns to the one beside.
        let seconds = film.frame_rate.seconds(at) + film.frame_rate.seconds(1) / 2.;
        let frame = video.frame(seconds).map_err(|e| e.to_string())?;
        RgbaImage::from_raw(frame.width(), frame.height(), frame.bytes().to_vec()).ok_or("A frame has no picture.".to_owned())
    };
    let poster = jpeg(frame(&open(film.width.max(film.height))?, 0)?)?;
    let strip = strip(film);
    let rows = strip.count.div_ceil(strip.columns);
    let mut sheet = RgbaImage::new(strip.columns * strip.width, rows * strip.height);
    // Twice as large, for a clean small one.
    let small = open(SIDE as u32 * 2)?;
    for at in 0..strip.count {
        if !goes_on() {
            return Err("cancelled".into());
        }
        let picture = frame(&small, at * strip.every)?;
        let picture = imageops::resize(&picture, strip.width, strip.height, imageops::FilterType::Triangle);
        let (column, row) = (at % strip.columns, at / strip.columns);
        imageops::replace(&mut sheet, &picture, i64::from(column * strip.width), i64::from(row * strip.height));
    }
    Ok((poster, (strip, jpeg(sheet)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::wire::reviews::Rate;
    #[test]
    fn a_strip_covers_the_video_whatever_its_length() {
        let of = |frames, num, den, width, height| {
            strip(&Film { width, height, frame_rate: Rate { num, den }, frames, audio: false })
        };
        assert_eq!(of(250, 25, 1, 1920, 1080), Strip { every: 6, columns: 20, count: 42, width: 160, height: 90 });
        assert_eq!(of(1, 25, 1, 1080, 1920), Strip { every: 6, columns: 1, count: 1, width: 90, height: 160 });
        let hour = of(3600 * 30, 30_000, 1001, 1920, 1080);
        assert_eq!((hour.every, hour.count), (540, 200));
        for frames in [1, 7, 199, 1201, 90_000, 864_000] {
            let strip = of(frames, 60, 1, 3840, 20);
            assert!((1..=MOST).contains(&strip.count) && strip.height >= 16, "{strip:?}");
            assert!((strip.count - 1) * strip.every < frames && strip.count * strip.every >= frames);
        }
    }
}
