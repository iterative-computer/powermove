//! The one scaler of every proxy: zimg (FFmpeg's `zscale`).
//!
//! FFmpeg's default scaler shifts codes when it changes range or depth:
//! R′G′B′ of more than 8 bits comes out 257/256 too bright, 8-bit full-range
//! Y′CbCr 255/257 too dark (3 codes of 1023 at white), and an opaque 8-bit
//! alpha 0.4 % transparent. It also ignores where chroma is sited and that
//! a frame is interlaced. zimg is exact in all of these.

use pm_media::probe::{FieldOrder, VideoProbe};

use crate::ProxyRecipe;

/// What a source's codes are, as the scaler must read them.
pub(crate) enum Codes<'a> {
    /// R′G′B′, written as Y′CbCr with this matrix (FFmpeg's name).
    Rgb { matrix: &'a str },
    YCbCr { full: bool, grid: Grid },
}

/// The pixel format the encoder takes for a recipe.
pub(crate) fn encoder_format(recipe: &ProxyRecipe) -> &'static str {
    match recipe.codec() {
        "h264" => "yuv420p",
        "prores_4444" => "ayuv64le",
        "hevc_10" | "hevc_small" => "p010le",
        _ => "p216le",
    }
}

/// The filters that resize a source to `recipe` and write limited-range
/// Y′CbCr with chroma sited left, in a planar twin of [`encoder_format`]
/// (4:2:0 is left to the last step, so a field of any height converts).
pub(crate) fn filter(recipe: &ProxyRecipe, codes: &Codes<'_>) -> String {
    let alpha = recipe.source_has_alpha;
    let output = match encoder_format(recipe) {
        "ayuv64le" if alpha => "yuva444p16le",
        "ayuv64le" => "yuv444p16le",
        "p010le" => "yuv422p10le",
        "yuv420p" => "yuv422p",
        _ => "yuv422p16le",
    };
    let (before, read) = match codes {
        Codes::Rgb { matrix } => (
            // Planar at the source's own depth: FFmpeg picks the one that
            // loses nothing.
            Some(
                if alpha {
                    "gbrap|gbrap10le|gbrap12le|gbrap16le|gbrapf32le"
                } else {
                    "gbrp|gbrp9le|gbrp10le|gbrp12le|gbrp14le|gbrp16le|gbrpf32le"
                }
                .to_owned(),
            ),
            format!("rin=full:m={matrix}"),
        ),
        Codes::YCbCr { full, grid } => (
            (!grid.whole()).then(|| {
                let depth = match grid.bits {
                    ..=8 => "",
                    9..=10 => "10le",
                    11..=12 => "12le",
                    _ => "16le",
                };
                format!("yuv{}444p{depth}", if alpha { "a" } else { "" })
            }),
            format!("rin={}", if *full { "full" } else { "limited" }),
        ),
    };
    let before = before.map_or(String::new(), |f| format!("format={f},"));
    format!(
        "{before}zscale=w={}:h={}:f=lanczos:{read}:r=limited:c=left,format={output}",
        recipe.width, recipe.height
    )
}

/// How a Y′CbCr source's samples lie.
#[derive(Clone, Copy)]
pub(crate) struct Grid {
    pub size: (u32, u32),
    pub log2_chroma: (u8, u8),
    pub bits: u8,
    pub interlaced: bool,
}

impl Grid {
    pub fn of(video: &VideoProbe) -> Self {
        let c = &video.codec;
        Grid {
            size: (c.width.max(0) as u32, c.height.max(0) as u32),
            log2_chroma: (c.log2_chroma_w, c.log2_chroma_h),
            bits: c.bit_depth,
            interlaced: matches!(
                video.fields.order,
                FieldOrder::TopFirst | FieldOrder::BottomFirst
            ),
        }
    }

    /// zimg takes whole chroma samples only (of each field, when
    /// interlaced): a source of another size has its chroma brought to full
    /// size first.
    fn whole(&self) -> bool {
        self.size.0.is_multiple_of(1 << self.log2_chroma.0)
            && self
                .size
                .1
                .is_multiple_of(1 << (self.log2_chroma.1 + u8::from(self.interlaced)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_protocol::priority::{ProxyFormat, ProxySize};

    /// Flat colour through the proxy filters, for every way a source stores
    /// its codes, against the H.273 equations in f64: nothing but the
    /// output's own rounding (half a 10-bit code for HEVC), and an opaque
    /// alpha stays opaque.
    #[test]
    fn codes_are_exact_from_every_source() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = std::path::PathBuf::from(std::env::var_os("PM_FFMPEG_DIR").unwrap())
            .join("bin/ffmpeg");
        let raw = dir.path().join("in.raw");
        let (w, h) = (64usize, 32usize);
        let samples = |v: u32, bits: u32, shift: u32| -> Vec<u8> {
            match bits {
                8 => vec![v as u8],
                _ => ((v << shift) as u16).to_le_bytes().to_vec(),
            }
        };
        let run = |pix: &str, data: &[u8], size: (usize, usize), vf: &str, out: &str| {
            std::fs::write(&raw, data).unwrap();
            let o = std::process::Command::new(&ffmpeg)
                .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", pix, "-s"])
                .arg(format!("{}x{}", size.0, size.1))
                .arg("-i")
                .arg(&raw)
                .args(["-frames:v", "1", "-vf", vf, "-pix_fmt", out])
                .args(["-f", "rawvideo", "-"])
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{pix} {vf}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            o.stdout
        };
        // Y′, Cb, Cr (and alpha) of an encoder frame, in 10-bit codes.
        let read = |d: &[u8], out: &str, (w, h): (usize, usize)| -> [f64; 4] {
            let at = |i: usize| f64::from(u16::from_le_bytes([d[i * 2], d[i * 2 + 1]])) / 64.0;
            if out == "ayuv64le" {
                [at(1), at(2), at(3), at(0) * 64.0 / 65535.0]
            } else {
                [at(0), at(w * h), at(w * h + 1), 1.0]
            }
        };
        let recipe = |format, size, alpha| {
            ProxyRecipe::new(format, size, w as u32, h as u32, 10, alpha).unwrap()
        };
        let mut failures = Vec::new();
        let mut check = |name: String, got: [f64; 4], want: [f64; 3], out: &str| {
            let bound = if out == "p010le" { 0.51 } else { 0.02 };
            if (0..3).any(|c| (got[c] - want[c]).abs() > bound) || (got[3] - 1.0).abs() > 1e-9 {
                failures.push(format!("{name} to {out}: {got:?}, not {want:?}"));
            }
        };
        for size in [ProxySize::Full, ProxySize::Half] {
            let targets = [
                (ProxyFormat::ProResHq, true),
                (ProxyFormat::ProResHq, false),
                (ProxyFormat::Hevc10, false),
            ];
            for (format, alpha) in targets {
                let recipe = recipe(format, size, alpha);
                let out = encoder_format(&recipe);
                let dims = (recipe.width as usize, recipe.height as usize);
                // R′G′B′.
                let layouts: &[(&str, u32)] = if alpha {
                    &[("rgba", 8), ("rgba64le", 16)]
                } else {
                    &[("rgb24", 8), ("gbrp10le", 10), ("gbrp12le", 12), ("rgb48le", 16)]
                };
                for &(pix, bits) in layouts {
                    for (matrix, kr, kb) in
                        [("bt709", 0.2126, 0.0722), ("bt2020nc", 0.2627, 0.0593)]
                    {
                        let max = (1u32 << bits) - 1;
                        for rgb in [[1.0, 1.0, 1.0], [0.5, 0.5, 0.5], [0.8, 0.5, 0.3]] {
                            let q = rgb.map(|v: f64| (v * f64::from(max)).round() as u32);
                            let mut data = Vec::new();
                            if pix.starts_with("gbrp") {
                                for c in [1, 2, 0] {
                                    data.extend(samples(q[c], bits, 0).repeat(w * h));
                                }
                            } else {
                                let mut px: Vec<u8> =
                                    q.iter().flat_map(|&v| samples(v, bits, 0)).collect();
                                if alpha {
                                    px.extend(samples(max, bits, 0));
                                }
                                data = px.repeat(w * h);
                            }
                            let [r, g, b] = q.map(|v| f64::from(v) / f64::from(max));
                            let y = kr * r + (1.0 - kr - kb) * g + kb * b;
                            let want = [
                                64.0 + 876.0 * y,
                                512.0 + 448.0 * (b - y) / (1.0 - kb),
                                512.0 + 448.0 * (r - y) / (1.0 - kr),
                            ];
                            let vf = filter(&recipe, &Codes::Rgb { matrix });
                            let d = run(pix, &data, (w, h), &vf, out);
                            check(
                                format!("{pix} {matrix} {rgb:?}"),
                                read(&d, out, dims),
                                want,
                                out,
                            );
                        }
                    }
                }
                // Y′CbCr, 4:2:0, full and limited range, and an odd size.
                for (bits, pix) in [
                    (8u32, if alpha { "yuva420p" } else { "yuv420p" }),
                    (8, if alpha { "yuva420p" } else { "yuvj420p" }),
                    (10, if alpha { "yuva420p10le" } else { "yuv420p10le" }),
                ] {
                    for (sw, sh) in [(w, h), (w + 1, h + 1)] {
                        for full in [true, false] {
                            if pix == "yuvj420p" && !full {
                                continue;
                            }
                            let max = f64::from((1u32 << bits) - 1);
                            let unit = f64::from(1u32 << (bits - 8));
                            for yuv in [[0.92, 0.5, 0.5], [0.3, 0.4, 0.7]] {
                                let q = yuv.map(|v: f64| (v * max).round() as u32);
                                let n = sw.div_ceil(2) * sh.div_ceil(2);
                                let mut data = samples(q[0], bits, 0).repeat(sw * sh);
                                data.extend(samples(q[1], bits, 0).repeat(n));
                                data.extend(samples(q[2], bits, 0).repeat(n));
                                if alpha {
                                    data.extend(samples(max as u32, bits, 0).repeat(sw * sh));
                                }
                                let [y, b, r] = q.map(f64::from);
                                let want = if full {
                                    [
                                        64.0 + 876.0 * y / max,
                                        512.0 + 896.0 * (b - 128.0 * unit) / max,
                                        512.0 + 896.0 * (r - 128.0 * unit) / max,
                                    ]
                                } else {
                                    [y, b, r].map(|v| v / unit * 4.0)
                                };
                                let grid = Grid {
                                    size: (sw as u32, sh as u32),
                                    log2_chroma: (1, 1),
                                    bits: bits as u8,
                                    interlaced: false,
                                };
                                let vf = filter(&recipe, &Codes::YCbCr { full, grid });
                                let d = run(pix, &data, (sw, sh), &vf, out);
                                check(
                                    format!("{pix} {sw}x{sh} full={full} {yuv:?}"),
                                    read(&d, out, dims),
                                    want,
                                    out,
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
