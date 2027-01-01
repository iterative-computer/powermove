//! What a review link's video is: what the Export sheet is set to, as a file
//! every browser plays.
use pm_builtins::delivery::Plan;
use pm_cloud_client::wire::reviews::{Film, Range, Rate};
use pm_promedia::export_panel::{Codec, DynamicRange, Format, Options};

/// The wire's `REVIEW_LIMITS`.
pub const SIDE: u32 = 4096;
pub const BYTES: u64 = 20 << 30;
pub const SECONDS: u32 = 4 * 3600;
/// A page plays no more frames in a second.
pub const FPS: u32 = 60;
const SOUND_KBPS: u32 = 256;

/// `options` for a page: H.264 in SDR, whatever else they say.
pub fn playable(mut options: Options) -> Options {
    options.format = Format::Mp4;
    options.codec = Codec::H264;
    options.dynamic_range = DynamicRange::Sdr;
    // Nothing but the video goes.
    options.captions_sidecar = "none".into();
    options
}
/// Has `plan` make a file for a page, and says its measures.
pub fn for_page(plan: &mut Plan) -> Result<(Film, Range), String> {
    let settings = plan.settings.as_mut().ok_or("There’s nothing to send.")?;
    let rate = Rate { num: settings.frame_rate.num, den: settings.frame_rate.den };
    // H.264 has no odd sides.
    let (width, height) = (settings.size.width & !1, settings.size.height & !1);
    (settings.size.width, settings.size.height) = (width, height);
    if width.max(height) > SIDE {
        return Err("That’s larger than a page plays. Choose 4K or less.".into());
    }
    if u64::from(rate.num) > u64::from(FPS) * u64::from(rate.den) {
        return Err("A page plays 60 frames in a second at most.".into());
    }
    let seconds = plan.frames as f64 * f64::from(rate.den) / f64::from(rate.num);
    if seconds > f64::from(SECONDS) {
        return Err("It’s longer than four hours. Set a work area and send that part.".into());
    }
    let kbps = settings.delivery.bitrate_kbps.unwrap_or(16_000) + SOUND_KBPS;
    if seconds * f64::from(kbps) * 125. > BYTES as f64 {
        return Err("The video would be larger than 20 GB. Send a shorter part, or lower the quality.".into());
    }
    settings.delivery.web = true;
    let frames = u32::try_from(plan.frames).map_err(|_| "It’s too long to send.")?;
    let range = Range { start: settings.range.start.get(), end: settings.range.end.get() };
    Ok((Film { width, height, frame_rate: rate, frames, audio: settings.audio }, range))
}
