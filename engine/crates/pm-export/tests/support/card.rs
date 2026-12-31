//! Two exports whose streams stand in for a card's off the Mac, where no
//! encoder runs: `tests/card_stream.rs` has VideoToolbox write them to
//! `tests/fixtures/card`, and the tests of `movie` put them in its container.

use std::path::Path;

use super::*;
use pm_time::Rate;

const WIDTH: u32 = 192;
const HEIGHT: u32 = 108;
/// Longer than two seconds: more than one keyframe.
const FRAMES: u64 = 75;

fn spec(file: &str, codec: Codec, container: Container, tags: ColorTags) -> ExportSpec {
    ExportSpec {
        width: WIDTH,
        height: HEIGHT,
        rate: Rate::FPS_29_97,
        frames: FRAMES,
        codec,
        container,
        tags,
        alpha: AlphaOutput::None,
        working: WorkingEncoding::Standard,
        dither: Dither::Off,
        audio: None,
        timecode: None,
        destination: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/card")
            .join(file),
        overwrite: Overwrite::Replace,
        mode: None,
    }
}

pub fn h264() -> ExportSpec {
    let codec = Codec::H264 {
        bitrate_bps: 200_000,
        web: false,
    };
    spec("h264.mp4", codec, Container::Mp4, ColorTags::Rec709QuickTime)
}

/// HEVC Main10 in PQ.
pub fn hevc() -> ExportSpec {
    let codec = Codec::Hevc {
        bitrate_bps: 200_000,
        ten_bit: true,
    };
    let metadata = HdrMetadata {
        primaries: [[8500, 39850], [6550, 2300], [35400, 14600]],
        white: [15635, 16450],
        max_luminance: 10_000_000,
        min_luminance: 1,
        max_cll: 0,
        max_fall: 0,
    };
    let tags = ColorTags::Rec2100Pq {
        white_nits: 203,
        metadata: Some(metadata),
    };
    spec("hevc.mov", codec, Container::Mov, tags)
}

/// Frame `n`: a block going over a gradient that shifts.
pub fn picture(n: u64) -> Vec<f32> {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let at = 2 * n as usize;
    let mut out = Vec::with_capacity(4 * w * h);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let block = (at..at + 32).contains(&x) && (40..72).contains(&y);
            let [r, g, b] = if block {
                [0.9, 0.7, 0.1]
            } else {
                [0.2 + 0.3 * u, 0.1 + 0.4 * v, 0.6 - n as f32 / 300.0]
            };
            out.extend([r, g, b, 1.0]);
        }
    }
    out
}
