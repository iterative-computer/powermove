//! What the CPU encoder-input conversion costs for one UHD frame, per
//! format and chroma decimation: wall time, and processor time summed over
//! the conversion's threads (the steadier figure on a busy machine), with a
//! checksum of the bytes it produced (a change that only makes it faster
//! leaves every checksum as it was).
//!
//! A measurement, not a gate: run it in a release build,
//! `cargo test --release -p pm-export --test measure_convert -- --ignored --nocapture`.

use std::time::Instant;

use pm_export::convert::{
    Chroma, ConvertParams, EncoderInput, Plane, PlaneData, WorkingFrame, convert_tagged,
};
use pm_export::pipeline::Sink;
use pm_export::{
    AlphaOutput, Codec, ColorTags, Container, Dither, InputFormat, Overwrite, Pipeline,
    ProResProfile, WorkingEncoding,
};

const W: u32 = 3840;
const H: u32 = 2160;

/// Detailed, saturated content with a smooth ramp under it, some of it
/// outside what video range codes (the delivery rule's path is exercised).
pub fn picture() -> Vec<f32> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut noise = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32
    };
    let mut out = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let ramp = x as f32 / W as f32;
            let lift = if (x / 64 + y / 64) % 9 == 0 { 0.3 } else { 0.0 };
            out.extend([
                0.6 * ramp + 0.5 * noise() + lift,
                0.5 * (1.0 - ramp) + 0.5 * noise(),
                0.2 + 0.7 * noise(),
                1.0,
            ]);
        }
    }
    out
}

/// Processor time this process has used, user and system, in milliseconds.
fn cpu_ms() -> f64 {
    // SAFETY: `getrusage` fills the zeroed struct it is given.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let ms = |t: libc::timeval| t.tv_sec as f64 * 1e3 + t.tv_usec as f64 / 1e3;
    ms(usage.ru_utime) + ms(usage.ru_stime)
}

fn checksum(planes: &[pm_export::convert::Plane]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |b: u8| {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    for plane in planes {
        match &plane.data {
            PlaneData::U8(v) => v.iter().for_each(|&b| eat(b)),
            PlaneData::U16(v) => v.iter().flat_map(|s| s.to_le_bytes()).for_each(&mut eat),
        }
    }
    hash
}

pub fn measure() {
    let rgba = picture();
    let frame = WorkingFrame {
        width: W,
        height: H,
        rgba: &rgba,
    };
    let pq = ColorTags::Rec2100Pq {
        white_nits: 203,
        metadata: None,
    };
    let hlg = ColorTags::Rec2100Hlg {
        white_nits: 203,
        peak_nits: 1000,
        metadata: None,
        dolby_vision: true,
    };
    let sdr = ColorTags::Rec709QuickTime;
    let cases = [
        ("420v 8-bit 4:2:0 (H.264), Rec.709", InputFormat::V420, sdr),
        ("yuv420p 8-bit 4:2:0 (VP9), Rec.709", InputFormat::I420, sdr),
        ("x420 10-bit 4:2:0 (HEVC), Rec.709", InputFormat::X420, sdr),
        ("x420 10-bit 4:2:0 (HEVC), PQ", InputFormat::X420, pq),
        ("x420 10-bit 4:2:0 (HEVC), HLG", InputFormat::X420, hlg),
        (
            "v216 10-bit 4:2:2 (ProRes 422), Rec.709",
            InputFormat::V216,
            sdr,
        ),
        ("v216 10-bit 4:2:2 (ProRes 422), PQ", InputFormat::V216, pq),
        (
            "v216 10-bit 4:2:2 (ProRes 422), HLG",
            InputFormat::V216,
            hlg,
        ),
        (
            "y416 12-bit 4:4:4 (ProRes 4444), Rec.709",
            InputFormat::Y416,
            sdr,
        ),
        ("y416 12-bit 4:4:4 (ProRes 4444), PQ", InputFormat::Y416, pq),
        (
            "y416 12-bit 4:4:4 (ProRes 4444), HLG",
            InputFormat::Y416,
            hlg,
        ),
    ];
    for (name, format, tags) in cases {
        for (dither, chroma) in [
            (false, Chroma::Footage),
            (false, Chroma::Filtered),
            (true, Chroma::Filtered),
        ] {
            let params = ConvertParams {
                working: WorkingEncoding::Standard,
                alpha: AlphaOutput::None,
                tags,
                dither,
                frame: 7,
            };
            let (mut wall, mut cpu) = (Vec::new(), Vec::new());
            let mut sum = 0;
            for _ in 0..7 {
                let (started, used) = (Instant::now(), cpu_ms());
                let out = convert_tagged(&frame, format, &params, tags, chroma).unwrap();
                wall.push(started.elapsed().as_secs_f64() * 1e3);
                cpu.push(cpu_ms() - used);
                sum = checksum(&out.planes);
            }
            wall.sort_by(f64::total_cmp);
            cpu.sort_by(f64::total_cmp);
            eprintln!(
                "MEASURE convert UHD {name}, {} {}: wall best {:.1} ms (median {:.1}), processor best {:.0} ms (median {:.0}), checksum {sum:016x}",
                match chroma {
                    Chroma::Footage => "inverse (point across)",
                    Chroma::Filtered => "filtered",
                },
                if dither { "dithered" } else { "undithered" },
                wall[0],
                wall[wall.len() / 2],
                cpu[0],
                cpu[cpu.len() / 2]
            );
        }
    }
}

/// A no-op sink that can lend the last frame's planes to the next conversion.
/// It isolates the conversion allocation cost from any encoder.
struct ReuseSink {
    recycle: bool,
    planes: Vec<Plane>,
}

impl Sink for ReuseSink {
    type Output = ();

    fn video(&mut self, _: u64, _: &EncoderInput) -> Result<(), pm_export::Error> {
        Ok(())
    }

    fn video_owned(&mut self, _: u64, input: EncoderInput) -> Result<(), pm_export::Error> {
        if self.recycle {
            self.planes = input.planes;
        }
        Ok(())
    }

    fn take_video_planes(&mut self) -> Vec<Plane> {
        std::mem::take(&mut self.planes)
    }

    fn audio(&mut self, _: &[f32]) -> Result<(), pm_export::Error> {
        Ok(())
    }

    fn finish(self) -> Result<(), pm_export::Error> {
        Ok(())
    }
}

fn reuse_spec(codec: Codec, container: Container) -> pm_export::ExportSpec {
    pm_export::ExportSpec {
        width: W,
        height: H,
        rate: pm_time::Rate::FPS_25,
        frames: 7,
        codec,
        container,
        tags: ColorTags::Rec709QuickTime,
        alpha: AlphaOutput::None,
        working: WorkingEncoding::Standard,
        dither: Dither::Off,
        audio: None,
        timecode: None,
        destination: std::path::PathBuf::from("/tmp/pm-export-measure-reuse"),
        overwrite: Overwrite::Fail,
        mode: None,
    }
}

/// Measures seven conversions through `Pipeline`: exactly the production
/// frame conversion path, with and without the sink lending plane memory back.
#[test]
#[ignore = "measurement: run in a release build with --ignored"]
fn measure_uhd_conversion_plane_reuse() {
    let rgba = picture();
    let frame = WorkingFrame {
        width: W,
        height: H,
        rgba: &rgba,
    };
    let cases = [
        (
            "420v 8-bit 4:2:0 (H.264)",
            reuse_spec(
                Codec::H264 {
                    bitrate_bps: 4_000_000,
                },
                Container::Mp4,
            ),
        ),
        (
            "yuv420p 8-bit 4:2:0 (VP9)",
            reuse_spec(
                Codec::Vp9 {
                    bitrate_bps: 4_000_000,
                },
                Container::Webm,
            ),
        ),
        (
            "x420 10-bit 4:2:0 (HEVC)",
            reuse_spec(
                Codec::Hevc {
                    bitrate_bps: 4_000_000,
                    ten_bit: true,
                },
                Container::Mp4,
            ),
        ),
        (
            "v216 10-bit 4:2:2 (ProRes 422)",
            reuse_spec(Codec::ProRes(ProResProfile::Standard), Container::Mov),
        ),
        (
            "y416 12-bit 4:4:4 (ProRes 4444)",
            reuse_spec(Codec::ProRes(ProResProfile::P4444), Container::Mov),
        ),
    ];
    for (name, spec) in cases {
        let mut results = [Vec::new(), Vec::new()];
        // Alternate the two modes so a machine-wide slowdown is shared by both.
        for _ in 0..5 {
            for recycle in [false, true] {
                let (started, used) = (Instant::now(), cpu_ms());
                let mut pipeline = Pipeline::new(
                    spec.clone(),
                    ReuseSink {
                        recycle,
                        planes: Vec::new(),
                    },
                )
                .unwrap();
                for _ in 0..spec.frames {
                    pipeline.push_frame_with(&frame, Chroma::Filtered).unwrap();
                }
                pipeline.finish().unwrap();
                results[usize::from(recycle)]
                    .push((started.elapsed().as_secs_f64() * 1e3, cpu_ms() - used));
            }
        }
        let best = |rows: &[(f64, f64)], i| {
            rows.iter()
                .map(|row| if i == 0 { row.0 } else { row.1 })
                .fold(f64::INFINITY, f64::min)
        };
        let (fw, fc) = (best(&results[0], 0), best(&results[0], 1));
        let (rw, rc) = (best(&results[1], 0), best(&results[1], 1));
        let plane_bytes: usize = pm_export::convert::plane_layout(spec.input_format(), W, H)
            .iter()
            .map(|(samples, rows, wide)| samples * rows * if *wide { 2 } else { 1 })
            .sum();
        eprintln!(
            "MEASURE convert-reuse UHD {name}, seven filtered frames: fresh wall {fw:.1} ms/processor {fc:.0} ms; recycled wall {rw:.1} ms/processor {rc:.0} ms; {:.1} MiB of plane allocation avoided per frame after the first",
            plane_bytes as f64 / (1024.0 * 1024.0),
        );
    }
}

#[test]
#[ignore = "measurement: run in a release build with --ignored"]
fn measure_uhd_conversion() {
    measure();
}

/// What an HDR export of UHD frames costs end to end (conversion, encoder,
/// container and the file check), in HEVC Main10 and ProRes 4444 XQ, PQ and
/// HLG: frames a second.
#[test]
#[ignore = "measurement: run in a release build with --ignored"]
fn measure_uhd_hdr_exports() {
    let rgba = picture();
    let pq = ColorTags::Rec2100Pq {
        white_nits: 203,
        metadata: None,
    };
    let hlg = ColorTags::Rec2100Hlg {
        white_nits: 203,
        peak_nits: 1000,
        metadata: None,
        dolby_vision: true,
    };
    let dir = std::env::temp_dir().join(format!("pm-export-hdr-speed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    const FRAMES: u64 = 48;
    for (name, codec, container) in [
        (
            "HEVC Main10 40 Mb/s",
            pm_export::Codec::Hevc {
                bitrate_bps: 40_000_000,
                ten_bit: true,
            },
            pm_export::Container::Mp4,
        ),
        (
            "ProRes 4444 XQ",
            pm_export::Codec::ProRes(pm_export::ProResProfile::P4444Xq),
            pm_export::Container::Mov,
        ),
    ] {
        for (label, tags) in [("PQ", pq), ("HLG", hlg)] {
            let destination = dir.join(format!("hdr.{}", container.extension()));
            let started = Instant::now();
            let mut job = pm_export::export(pm_export::ExportSpec {
                width: W,
                height: H,
                rate: pm_time::Rate::new(24, 1).unwrap(),
                frames: FRAMES,
                codec,
                container,
                tags,
                alpha: AlphaOutput::None,
                working: WorkingEncoding::Standard,
                dither: pm_export::Dither::Off,
                audio: None,
                timecode: None,
                destination: destination.clone(),
                overwrite: pm_export::Overwrite::Replace,
                mode: None,
            })
            .unwrap();
            for _ in 0..FRAMES {
                job.push_frame(&WorkingFrame {
                    width: W,
                    height: H,
                    rgba: &rgba,
                })
                .unwrap();
            }
            let handed = started.elapsed().as_secs_f64();
            job.finish().unwrap();
            let total = started.elapsed().as_secs_f64();
            eprintln!(
                "MEASURE export UHD {name} {label}, {FRAMES} frames: {:.1} fps end to end ({total:.1} s; frames handed over in {handed:.1} s)",
                FRAMES as f64 / total
            );
            let _ = std::fs::remove_file(&destination);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
