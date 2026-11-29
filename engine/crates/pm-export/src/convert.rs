//! Encoder input on the CPU (section 17, "Encoder input"; section 9).
//!
//! Converts premultiplied RGBA working frames (Rec.709 primaries; E-encoded in
//! Standard, linear with linear blending on) into what each encoder takes:
//! `y416` for ProRes 4444, `v216` for ProRes 422 (amendment 6), `420v` for H.264
//! and HEVC Main, `x420` for HEVC Main10, `v0a8` for HEVC with alpha (S2),
//! `yuv420p` and `yuva420p` for libvpx, and full-range RGBA for PNG. This is the
//! reference the GPU encoder-input pass is checked against and the fallback when
//! no GPU pass runs. It follows S2's prototype pass
//! (spike S2's `pipeline.wgsl`, docs/engine/spikes/S2.md) exactly, in f64:
//!
//! * alpha: opaque outputs take premultiplied values (compositing over black);
//!   straight outputs unpremultiply, guarded below α = 1/4096; premultiplied outputs
//!   premultiply in the encoded domain;
//! * Rec.709 matrix (Kr 0.2126, Kb 0.0722);
//! * normalization: 16-bit Y′ = 4096 + 56064·Y′, C = 32768 + 57344·C (section 13);
//!   10-bit Y′ = 64 + 876·Y′, C = 512 + 896·C; 8-bit Y′ = 16 + 219·Y′,
//!   C = 128 + 224·C; RGB full range 0..2ⁿ − 1;
//! * chroma ([`Chroma`]): rendered frames are decimated band-limited by the
//!   tent kernel, `[1, 2, 1] / 4` across on the co-sited (even) column for
//!   4:2:2 and 4:2:0, and between rows for 4:2:0 where the output's chroma
//!   sits (`ColorTags::chroma_location`): `[1, 3, 3, 1] / 8` on rows 2y − 1
//!   to 2y + 2 for Rec.709 (siting type 0), `[1, 2, 1] / 4` on rows 2y − 1
//!   to 2y + 1 for BT.2100 (top-left, type 2), clamped, on Y′CbCr; a frame
//!   of untouched footage takes
//!   the exact inverse of the renderer's upsampling instead (point decimation
//!   across, `pm_color::chroma::VERTICAL_420` down), so a 4:2:x source keeps
//!   its chroma (section 2 invariant (1));
//! * dither (when on): `dither_offset` at the output's LSB — 16 units of `y416`
//!   (12-bit), 64 units of `v216` (10-bit), one code of `x420` (10-bit), one 8-bit
//!   or 16-bit code; never on alpha;
//! * rounding half to even (WGSL `round`), then clipping to the codable range:
//!   12-bit 16..4079 (`y416` 256..65264), 10-bit 4..1019 (`v216` 256..65216,
//!   `x420` 4..1019 in the high bits), 8-bit 1..254. Alpha and RGB are full range.

use crate::Error;
use crate::dither::dither_offset;
use crate::settings::{AlphaOutput, ChromaLocation, ColorTags, InputFormat, WorkingEncoding};

pub const KR: f64 = 0.2126;
pub const KB: f64 = 0.0722;
pub const KG: f64 = 1.0 - KR - KB;

/// Below this alpha, unpremultiplied color is zero (section 9, "Alpha").
pub const ALPHA_GUARD: f64 = 1.0 / 4096.0;

/// A premultiplied RGBA working frame, row-major, tightly packed.
#[derive(Clone, Copy, Debug)]
pub struct WorkingFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [f32],
}

/// One plane of encoder input, tightly packed rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaneData {
    U16(Vec<u16>),
    U8(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    pub data: PlaneData,
    /// Samples (u16 or u8 units) per row.
    pub row_samples: usize,
    pub rows: usize,
}

impl Plane {
    pub fn u16(&self) -> Option<&[u16]> {
        match &self.data {
            PlaneData::U16(v) => Some(v),
            PlaneData::U8(_) => None,
        }
    }

    pub fn u8(&self) -> Option<&[u8]> {
        match &self.data {
            PlaneData::U8(v) => Some(v),
            PlaneData::U16(_) => None,
        }
    }

    /// Bytes per tightly packed row.
    pub fn row_bytes(&self) -> usize {
        match self.data {
            PlaneData::U16(_) => self.row_samples * 2,
            PlaneData::U8(_) => self.row_samples,
        }
    }
}

/// An encoder-input frame: what is copied into the CVPixelBuffer VideoToolbox encodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncoderInput {
    pub format: InputFormat,
    pub width: u32,
    pub height: u32,
    pub planes: Vec<Plane>,
    /// An HDR frame's light as the file carries it, measured while it was
    /// converted (`None` for SDR, or input converted elsewhere).
    pub light: Option<FrameLight>,
}

/// A frame's light in cd/m²: its brightest pixel's largest of R, G and B,
/// and the frame's average of that largest value (what MaxCLL and MaxFALL
/// take the most of, CTA-861.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameLight {
    pub peak: u16,
    pub average: u16,
}

/// Each luma row's light as it is converted: rows may be converted more
/// than once (a subsampled row is read by two blocks), always to the same
/// values, so a row's measure is stored, not added.
struct RowLight(Vec<[std::sync::atomic::AtomicU64; 2]>);

impl RowLight {
    fn new(rows: usize) -> Self {
        Self((0..rows).map(|_| Default::default()).collect())
    }
    fn put(&self, y: usize, (peak, sum): (f64, f64)) {
        use std::sync::atomic::Ordering::Relaxed;
        self.0[y][0].store(peak.to_bits(), Relaxed);
        self.0[y][1].store(sum.to_bits(), Relaxed);
    }
    fn frame(&self, pixels: usize) -> FrameLight {
        use std::sync::atomic::Ordering::Relaxed;
        let (mut peak, mut sum) = (0f64, 0f64);
        for [p, s] in &self.0 {
            peak = peak.max(f64::from_bits(p.load(Relaxed)));
            sum += f64::from_bits(s.load(Relaxed));
        }
        let nits = |v: f64| v.round().clamp(0.0, f64::from(u16::MAX)) as u16;
        FrameLight {
            peak: nits(peak),
            average: nits(sum / pixels.max(1) as f64),
        }
    }
}

/// The plane geometry of `format` at `width` × `height`: (samples per row, rows, 16-bit).
pub fn plane_layout(format: InputFormat, width: u32, height: u32) -> Vec<(usize, usize, bool)> {
    let (w, h) = (width as usize, height as usize);
    match format {
        InputFormat::Y416 => vec![(w * 4, h, true)],
        InputFormat::V216 => vec![(w * 2, h, true)],
        InputFormat::V420 => vec![(w, h, false), (w, h / 2, false)],
        InputFormat::X420 => vec![(w, h, true), (w, h / 2, true)],
        InputFormat::V0a8 => vec![(w, h, false), (w, h / 2, false), (w, h, false)],
        InputFormat::I420 => vec![(w, h, false), (w / 2, h / 2, false), (w / 2, h / 2, false)],
        InputFormat::I420a => vec![
            (w, h, false),
            (w / 2, h / 2, false),
            (w / 2, h / 2, false),
            (w, h, false),
        ],
        InputFormat::Rgba8 => vec![(w * 4, h, false)],
        InputFormat::Rgba16 => vec![(w * 4, h, true)],
    }
}

fn fresh_plane(samples: usize, rows: usize, wide: bool) -> Plane {
    Plane {
        data: if wide {
            PlaneData::U16(vec![0; samples * rows])
        } else {
            PlaneData::U8(vec![0; samples * rows])
        },
        row_samples: samples,
        rows,
    }
}

/// Planes ready to be written for `format` at `width` × `height`, keeping
/// the allocation of every plane of `reused` that already has the right
/// element type. Reused contents are not read: every conversion path below
/// writes every sample before the planes are returned.
fn prepare_planes(format: InputFormat, width: u32, height: u32, reused: Vec<Plane>) -> Vec<Plane> {
    let layout = plane_layout(format, width, height);
    if reused.len() != layout.len() {
        return layout
            .into_iter()
            .map(|(samples, rows, wide)| fresh_plane(samples, rows, wide))
            .collect();
    }
    reused
        .into_iter()
        .zip(layout)
        .map(|(mut plane, (samples, rows, wide))| {
            let matches = match &plane.data {
                PlaneData::U16(_) => wide,
                PlaneData::U8(_) => !wide,
            };
            if !matches {
                return fresh_plane(samples, rows, wide);
            }
            match &mut plane.data {
                PlaneData::U16(v) => v.resize(samples * rows, 0),
                PlaneData::U8(v) => v.resize(samples * rows, 0),
            }
            plane.row_samples = samples;
            plane.rows = rows;
            plane
        })
        .collect()
}

fn u16_mut(plane: &mut Plane) -> &mut Vec<u16> {
    match &mut plane.data {
        PlaneData::U16(v) => v,
        PlaneData::U8(_) => unreachable!("prepare_planes keeps each plane's element type"),
    }
}

fn u8_mut(plane: &mut Plane) -> &mut Vec<u8> {
    match &mut plane.data {
        PlaneData::U8(v) => v,
        PlaneData::U16(_) => unreachable!("prepare_planes keeps each plane's element type"),
    }
}

impl EncoderInput {
    /// Checks the planes match the format's layout.
    pub fn validate(&self) -> Result<(), Error> {
        let layout = plane_layout(self.format, self.width, self.height);
        let ok = layout.len() == self.planes.len()
            && layout
                .iter()
                .zip(&self.planes)
                .all(|(&(samples, rows, wide), p)| {
                    p.row_samples == samples
                        && p.rows == rows
                        && match &p.data {
                            PlaneData::U16(v) => wide && v.len() == samples * rows,
                            PlaneData::U8(v) => !wide && v.len() == samples * rows,
                        }
                });
        if ok {
            Ok(())
        } else {
            Err(Error::InvalidFrame(format!(
                "encoder input does not match '{}' at {}×{}",
                String::from_utf8_lossy(&self.format.fourcc()),
                self.width,
                self.height
            )))
        }
    }
}

/// How working values become encoder input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConvertParams {
    pub working: WorkingEncoding,
    pub alpha: AlphaOutput,
    /// Output tags; the codes are display-encoded (E) whatever the transfer tag.
    pub tags: ColorTags,
    pub dither: bool,
    /// Frame index: the dither seed.
    pub frame: u32,
}

/// The display encoding E: the sRGB piecewise curve extended to all reals.
pub fn e_encode(x: f64) -> f64 {
    let a = x.abs();
    let v = if a <= 0.003_130_8 {
        12.92 * a
    } else {
        1.055 * a.powf(1.0 / 2.4) - 0.055
    };
    v.copysign(x)
}

/// E⁻¹.
pub fn e_decode(x: f64) -> f64 {
    let a = x.abs();
    let v = if a <= 0.040_45 {
        a / 12.92
    } else {
        ((a + 0.055) / 1.055).powf(2.4)
    };
    v.copysign(x)
}

pub fn rgb_to_ycbcr(c: [f64; 3]) -> [f64; 3] {
    let y = KR * c[0] + KG * c[1] + KB * c[2];
    [
        y,
        (c[2] - y) / (2.0 * (1.0 - KB)),
        (c[0] - y) / (2.0 * (1.0 - KR)),
    ]
}

pub fn ycbcr_to_rgb(y: f64, cb: f64, cr: f64) -> [f64; 3] {
    let r = y + 2.0 * (1.0 - KR) * cr;
    let b = y + 2.0 * (1.0 - KB) * cb;
    [r, (y - KR * r - KB * b) / KG, b]
}

/// Encoded (stream-domain) RGB and alpha of a premultiplied working pixel.
pub fn output_rgba(w: [f32; 4], working: WorkingEncoding, alpha: AlphaOutput) -> ([f64; 3], f64) {
    let c = [w[0] as f64, w[1] as f64, w[2] as f64];
    let a = (w[3] as f64).clamp(0.0, 1.0);
    let encode = |c: [f64; 3]| match working {
        WorkingEncoding::Standard => c,
        WorkingEncoding::Linear => [e_encode(c[0]), e_encode(c[1]), e_encode(c[2])],
    };
    let straight = || {
        if a < ALPHA_GUARD {
            [0.0; 3]
        } else {
            [c[0] / a, c[1] / a, c[2] / a]
        }
    };
    match alpha {
        AlphaOutput::None => (encode(c), 1.0),
        AlphaOutput::Straight => (encode(straight()), a),
        AlphaOutput::Premultiplied => match working {
            // Identity output transform: premultiplied working values are written as they are.
            WorkingEncoding::Standard => (c, a),
            WorkingEncoding::Linear => {
                let e = encode(straight());
                ([e[0] * a, e[1] * a, e[2] * a], a)
            }
        },
    }
}

/// Resolve output alpha while RGB is floating. With `deliver` (every SDR RGB
/// output, 8 and 16 bit) the shared delivery rule (`pm_color::delivery`)
/// applies to straight display-encoded Rec.709. SDR Y′CbCr keeps its codable
/// headroom (superwhites and sub-blacks of untouched footage pass through,
/// section 2's transparency bar), which players show as the same clipped
/// picture. The output's transfer tag is a label: Standard reads transfers 1
/// and 13 as the same display encoding (`pm_color::cicp::output_encoding`),
/// so every SDR output carries the same codes whichever it is tagged with.
fn tagged_output_rgba(
    w: [f32; 4],
    working: WorkingEncoding,
    alpha: AlphaOutput,
    tags: ColorTags,
    deliver: bool,
) -> ([f64; 3], f64) {
    let (rgb, a) = output_rgba(w, working, alpha);
    let rgb = match (deliver && !tags.is_hdr(), alpha) {
        (false, _) => rgb,
        // The identity output transform: premultiplied values as they are,
        // each channel bounded by its coverage.
        (true, AlphaOutput::Premultiplied) => pm_color::delivery::sdr_premultiplied(rgb, a),
        (true, _) => pm_color::delivery::sdr(rgb),
    };
    (rgb, a)
}

/// The normalized luma and chroma a Y′CbCr input format can code (its
/// quantizers' clipping ranges, below).
fn codable(format: InputFormat) -> ([f64; 2], [f64; 2]) {
    let (luma, chroma) = match format {
        InputFormat::Y416 => (
            ((256.0 - 4096.0) / 56064.0, (65264.0 - 4096.0) / 56064.0),
            ((256.0 - 32768.0) / 57344.0, (65264.0 - 32768.0) / 57344.0),
        ),
        InputFormat::V216 | InputFormat::X420 => (
            ((4.0 - 64.0) / 876.0, (1019.0 - 64.0) / 876.0),
            ((4.0 - 512.0) / 896.0, (1019.0 - 512.0) / 896.0),
        ),
        _ => (
            ((1.0 - 16.0) / 219.0, (254.0 - 16.0) / 219.0),
            ((1.0 - 128.0) / 224.0, (254.0 - 128.0) / 224.0),
        ),
    };
    // Two codes of slack: footage at the edge of the range (its decode and
    // reconversion in float) is still the footage's own value.
    let (l, c) = (2.0 / 219.0, 2.0 / 224.0);
    ([luma.0 - l, luma.1 + l], [chroma.0 - c, chroma.1 + c])
}

/// Quantize one mapped, transfer-encoded SDR output pixel. Call only at an
/// 8-bit Rec.709-primary output boundary; never on float or Display P3.
pub fn rgba8_pixel(
    w: [f32; 4],
    working: WorkingEncoding,
    alpha: AlphaOutput,
    tags: ColorTags,
    dither: [f64; 3],
) -> [u8; 4] {
    let (rgb, a) = tagged_output_rgba(w, working, alpha, tags, true);
    let a8 = code(a * 255.0, 0.0, 255.0) as u8;
    if alpha == AlphaOutput::Straight && a8 == 0 {
        return [0; 4];
    }
    [
        code(rgb[0] * 255.0 + dither[0], 0.0, 255.0) as u8,
        code(rgb[1] * 255.0 + dither[1], 0.0, 255.0) as u8,
        code(rgb[2] * 255.0 + dither[2], 0.0, 255.0) as u8,
        a8,
    ]
}

fn code(v: f64, lo: f64, hi: f64) -> f64 {
    v.round_ties_even().clamp(lo, hi)
}

fn pixel(frame: &WorkingFrame, x: usize, y: usize) -> [f32; 4] {
    let i = (y * frame.width as usize + x) * 4;
    [
        frame.rgba[i],
        frame.rgba[i + 1],
        frame.rgba[i + 2],
        frame.rgba[i + 3],
    ]
}

/// How a frame's chroma is decimated for a subsampled output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chroma {
    /// Band-limited, for every rendered frame: the tent kernel sited where
    /// the output's chroma sits (`pm_color::chroma::TENT_COSITED` across;
    /// between rows `TENT_CENTERED`, or `TENT_COSITED` for a top-left
    /// output). Thin coloured detail keeps its colour at either pixel
    /// parity, and no tap is negative.
    #[default]
    Filtered,
    /// The exact inverse of the renderer's upsampling (point decimation at
    /// the co-sited column, `pm_color::chroma::VERTICAL_420` between rows),
    /// for a frame that is untouched footage whose chroma the renderer
    /// upsampled at the output's factors and siting: it passes through.
    Footage,
}

/// Filter taps: (offset in luma pixels, weight).
type Taps = &'static [(i64, f64)];

impl Chroma {
    /// Taps across (columns from `2x`) and down (rows from `2y`, 4:2:0)
    /// for an output whose chroma sits at `location`.
    fn taps(self, location: ChromaLocation) -> (Taps, Taps) {
        use pm_color::chroma::{TENT_CENTERED, TENT_COSITED, VERTICAL_420};
        match (self, location) {
            (Chroma::Filtered, ChromaLocation::Left) => (&TENT_COSITED, &TENT_CENTERED),
            (Chroma::Filtered, ChromaLocation::TopLeft) => (&TENT_COSITED, &TENT_COSITED),
            // The inverse of the renderer's upsampling of a source centred
            // between rows (the only footage the exporter passes through).
            (Chroma::Footage, _) => (&[(0, 1.0)], &VERTICAL_420),
        }
    }
}

/// One luma row of a frame as normalized Y′CbCr and alpha.
struct YccRow {
    /// The row this holds (`usize::MAX`: none yet).
    y: usize,
    luma: Vec<f64>,
    chroma: Vec<[f64; 2]>,
    alpha: Vec<f64>,
}

/// A conversion worker's scratch, made once and kept across its rows: the
/// luma rows around the chroma row it is on (each converted once, whichever
/// taps and planes read it; four consecutive rows never share a slot), the
/// blocks' fit decisions for one row of blocks, and the chroma accumulator.
struct RowCache {
    rows: [YccRow; 4],
    fits: Vec<bool>,
    /// The luma row `fits` was decided on (`usize::MAX`: none yet).
    fits_row: usize,
    acc: Vec<[f64; 2]>,
    /// An HDR row's transform: its buffers and its values.
    hdr: crate::hdr::RowScratch,
    hdr_row: Vec<([f64; 3], f64)>,
}

impl RowCache {
    fn new(w: usize) -> Self {
        Self {
            rows: std::array::from_fn(|_| YccRow {
                y: usize::MAX,
                luma: vec![0.0; w],
                chroma: vec![[0.0; 2]; w],
                alpha: vec![0.0; w],
            }),
            fits: vec![false; w / 2],
            fits_row: usize::MAX,
            acc: vec![[0.0; 2]; w / 2],
            hdr: Default::default(),
            hdr_row: Vec::new(),
        }
    }
}

/// Decimates chroma into `cache.acc`: rows `base + k` for each tap of
/// `down`, columns `2x + k` for each tap of `across`, clamped to the frame.
fn decimate(
    cache: &mut RowCache,
    fill: &impl Fn(usize, &mut RowCache),
    base: usize,
    down: Taps,
    across: Taps,
    w: usize,
    h: usize,
) {
    cache.acc.fill([0.0; 2]);
    for &(k, wy) in down {
        let y = (base as i64 + k).clamp(0, h as i64 - 1) as usize;
        fill(y, cache);
        let RowCache { rows, acc, .. } = cache;
        let line = &rows[y & 3].chroma;
        for (cx, o) in acc.iter_mut().enumerate() {
            for &(dx, wx) in across {
                let c = line[(2 * cx as i64 + dx).clamp(0, w as i64 - 1) as usize];
                o[0] += wy * wx * c[0];
                o[1] += wy * wx * c[1];
            }
        }
    }
}

/// Writes the planes of a 4:2:0 output in one pass over the frame: luma rows
/// `2y` and `2y + 1`, interleaved CbCr row `y`, and alpha when asked for.
/// Same-length plane allocations are kept; every sample is written below.
#[allow(clippy::too_many_arguments)]
fn planes_420<T: Send + Clone + Default>(
    w: usize,
    h: usize,
    with_alpha: bool,
    fill: &(impl Fn(usize, &mut RowCache) + Sync),
    across: Taps,
    down: Taps,
    luma_code: impl Fn(f64, usize, usize) -> T + Sync,
    chroma_code: impl Fn(f64, usize, usize, u32) -> T + Sync,
    luma: &mut Vec<T>,
    cbcr: &mut Vec<T>,
    alpha: &mut Vec<u8>,
) {
    luma.resize(w * h, T::default());
    cbcr.resize(w * h / 2, T::default());
    let alpha_len = if with_alpha {
        alpha.resize(w * h, 0);
        2 * w
    } else {
        alpha.clear();
        0
    };
    crate::par::planes_with(
        (luma, 2 * w),
        (cbcr, w),
        (alpha, alpha_len),
        || RowCache::new(w),
        |cache, cy, l, c, a| {
            for r in 0..2 {
                let y = 2 * cy + r;
                fill(y, cache);
                let row = &cache.rows[y & 3];
                for (x, o) in l[r * w..(r + 1) * w].iter_mut().enumerate() {
                    *o = luma_code(row.luma[x], x, y);
                }
                if with_alpha {
                    for (x, o) in a[r * w..(r + 1) * w].iter_mut().enumerate() {
                        *o = code(row.alpha[x] * 255.0, 0.0, 255.0) as u8;
                    }
                }
            }
            decimate(cache, fill, 2 * cy, down, across, w, h);
            for (cx, v) in cache.acc.iter().enumerate() {
                c[cx * 2] = chroma_code(v[0], cx, cy, 1);
                c[cx * 2 + 1] = chroma_code(v[1], cx, cy, 2);
            }
        },
    );
}

fn working_dimensions(frame: &WorkingFrame) -> Result<(usize, usize), Error> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 || w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(frame.rgba.len())
    {
        return Err(Error::InvalidFrame(format!(
            "working frame {}×{} has {} floats",
            w,
            h,
            frame.rgba.len()
        )));
    }
    Ok((w, h))
}

fn rgba_quant(
    frame: &WorkingFrame,
    params: &ConvertParams,
    x: usize,
    y: usize,
    scale: f64,
) -> [f64; 4] {
    let p = pixel(frame, x, y);
    let (c, a) = tagged_output_rgba(p, params.working, params.alpha, params.tags, true);
    let d = |ch| {
        if params.dither {
            dither_offset(params.frame, x as u32, y as u32, ch)
        } else {
            0.0
        }
    };
    [
        code(c[0] * scale + d(0), 0.0, scale),
        code(c[1] * scale + d(1), 0.0, scale),
        code(c[2] * scale + d(2), 0.0, scale),
        code(a * scale, 0.0, scale),
    ]
}

fn fill_rgba8(frame: &WorkingFrame, params: &ConvertParams, out: &mut [u8]) {
    let w = frame.width as usize;
    crate::par::rows(out, w * 4, |y, row| {
        for x in 0..w {
            let dither = std::array::from_fn(|ch| {
                if params.dither {
                    dither_offset(params.frame, x as u32, y as u32, ch as u32)
                } else {
                    0.0
                }
            });
            let q = rgba8_pixel(
                pixel(frame, x, y),
                params.working,
                params.alpha,
                params.tags,
                dither,
            );
            row[x * 4..x * 4 + 4].copy_from_slice(&q);
        }
    });
}

/// Convert to full-range RGBA8 while reusing the caller's allocation.
/// Invalid dimensions or sample counts leave the destination untouched.
pub fn convert_rgba8_into(
    frame: &WorkingFrame,
    params: &ConvertParams,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    working_dimensions(frame)?;
    if params.tags.is_hdr() {
        return Err(Error::InvalidSpec(
            "RGBA8 cannot represent HDR output".into(),
        ));
    }
    out.resize(frame.rgba.len(), 0);
    fill_rgba8(frame, params, out);
    Ok(())
}

/// Converts one frame of untouched footage to `format`: chroma by the exact
/// inverse of the renderer's upsampling ([`Chroma::Footage`]), the reference
/// section 2's pass-through invariants are measured against. Deliveries
/// convert with [`convert_tagged`] and the decimation their frame takes.
/// Rows are converted in parallel (`crate::par`); every sample depends only
/// on its own inputs, so the result is the same bytes on any number of
/// threads.
pub fn convert(
    frame: &WorkingFrame,
    format: InputFormat,
    params: &ConvertParams,
) -> Result<EncoderInput, Error> {
    convert_tagged(frame, format, params, params.tags, Chroma::Footage)
}

/// Applies the selected SDR/HDR output transform before quantization and
/// chroma decimation (`chroma`).
pub fn convert_tagged(
    frame: &WorkingFrame,
    format: InputFormat,
    params: &ConvertParams,
    tags: crate::settings::ColorTags,
    chroma: Chroma,
) -> Result<EncoderInput, Error> {
    convert_tagged_reusing(frame, format, params, tags, chroma, Vec::new())
}

/// [`convert_tagged`], writing into the allocations of `reused` planes when
/// they match the output layout. Only their memory is reused: every returned
/// sample is written from `frame`, so the result is bit-for-bit the same as
/// [`convert_tagged`].
pub(crate) fn convert_tagged_reusing(
    frame: &WorkingFrame,
    format: InputFormat,
    params: &ConvertParams,
    tags: crate::settings::ColorTags,
    chroma: Chroma,
    reused: Vec<Plane>,
) -> Result<EncoderInput, Error> {
    if tags.is_hdr() {
        crate::hdr::validate(tags)?;
        if !matches!(
            format,
            InputFormat::Y416 | InputFormat::V216 | InputFormat::X420
        ) {
            return Err(Error::InvalidSpec(
                "HDR conversion needs a 10-bit or higher video input".into(),
            ));
        }
    }
    let params = &ConvertParams { tags, ..*params };
    let (across, down) = chroma.taps(tags.chroma_location());
    let (w, h) = working_dimensions(frame)?;
    let horizontal = !matches!(
        format,
        InputFormat::Y416 | InputFormat::Rgba8 | InputFormat::Rgba16
    );
    let vertical = !matches!(
        format,
        InputFormat::Y416 | InputFormat::V216 | InputFormat::Rgba8 | InputFormat::Rgba16
    );
    if horizontal && w % 2 != 0 || vertical && h % 2 != 0 {
        return Err(Error::InvalidFrame(
            "subsampled encoder input needs even dimensions".into(),
        ));
    }
    let dither = params
        .dither
        .then(|| crate::dither::FrameDither::new(params.frame));
    let d = |x: usize, y: usize, ch: u32| -> f64 {
        dither
            .as_ref()
            .map_or(0.0, |tile| tile.at(x, y, ch as usize))
    };
    // SDR Y′CbCr carries extended RGB that the stream can code (superwhites,
    // sub-blacks and footage's own out-of-gamut colors keep their values, so
    // untouched footage passes through, and a player's per-channel display
    // clip shows the delivery rule's picture). A colour it cannot code takes
    // the delivery rule (`pm_color::delivery`) first, never a chroma clip
    // that shifts its hue.
    // The decision is made where chroma is sited (the first pixel of a 4:2:2
    // pair or a 4:2:0 block, whose chroma is the coded sample) and holds for
    // every pixel sharing it, so reconstruction overshoot between samples
    // never changes footage.
    let (luma, chroma) = codable(format);
    let extended = |x: usize, y: usize| {
        tagged_output_rgba(
            pixel(frame, x, y),
            params.working,
            params.alpha,
            tags,
            false,
        )
    };
    // Whether the stream can code a colour (extended RGB in the output
    // encoding) as it is.
    let fit_of = |v: [f64; 3]| {
        (luma[0]..=luma[1]).contains(&v[0])
            && (chroma[0]..=chroma[1]).contains(&v[1])
            && (chroma[0]..=chroma[1]).contains(&v[2])
    };
    let delivered = |x: usize, y: usize| {
        tagged_output_rgba(pixel(frame, x, y), params.working, params.alpha, tags, true)
    };
    // A pixel of an output that is not subsampled: it decides for itself.
    let ycc = |x: usize, y: usize| -> ([f64; 3], f64) {
        if tags.is_hdr() {
            crate::hdr::output_ycbcra(pixel(frame, x, y), params.working, params.alpha, tags)
        } else {
            let (rgb, alpha) = extended(x, y);
            let v = rgb_to_ycbcr(rgb);
            if fit_of(v) {
                (v, alpha)
            } else {
                let (rgb, alpha) = delivered(x, y);
                (rgb_to_ycbcr(rgb), alpha)
            }
        }
    };
    // One luma row of a subsampled output as normalized Y′CbCr, every pixel
    // evaluated once: the values `ycc` gives, with each block's fit decided
    // once (on its first pixel, on the row it is sited on) for the pixels
    // sharing it.
    let light = RowLight::new(if tags.is_hdr() { h } else { 0 });
    let fill = |y: usize, cache: &mut RowCache| {
        if cache.rows[y & 3].y == y {
            return;
        }
        let RowCache {
            rows,
            fits,
            fits_row,
            hdr,
            hdr_row,
            ..
        } = cache;
        let row = &mut rows[y & 3];
        let mut put = |x: usize, (c, a): ([f64; 3], f64)| {
            row.luma[x] = c[0];
            row.chroma[x] = [c[1], c[2]];
            row.alpha[x] = a;
        };
        if tags.is_hdr() {
            hdr_row.resize(w, ([0.0; 3], 0.0));
            light.put(
                y,
                crate::hdr::output_row(
                    &frame.rgba[y * w * 4..(y + 1) * w * 4],
                    params.working,
                    params.alpha,
                    tags,
                    hdr,
                    hdr_row,
                ),
            );
            for (x, value) in hdr_row.iter().enumerate() {
                put(x, *value);
            }
        } else {
            // The row the blocks of this row are sited on.
            let sited = if vertical { y - y % 2 } else { y };
            if sited != y && *fits_row != sited {
                for (cx, fit) in fits.iter_mut().enumerate() {
                    *fit = fit_of(rgb_to_ycbcr(extended(2 * cx, sited).0));
                }
                *fits_row = sited;
            }
            for (cx, fit) in fits.iter_mut().enumerate() {
                let (x0, x1) = (2 * cx, 2 * cx + 1);
                let (rgb, a) = extended(x0, y);
                let v = rgb_to_ycbcr(rgb);
                if sited == y {
                    *fit = fit_of(v);
                }
                if *fit {
                    put(x0, (v, a));
                    let (rgb, alpha) = extended(x1, y);
                    put(x1, (rgb_to_ycbcr(rgb), alpha));
                } else {
                    for x in [x0, x1] {
                        let (rgb, alpha) = delivered(x, y);
                        put(x, (rgb_to_ycbcr(rgb), alpha));
                    }
                }
            }
            *fits_row = sited;
        }
        row.y = y;
    };
    // Quantizers at the output depth (dither in the output domain, then round
    // half to even and clip to the codable range).
    let luma8 = |v: f64, x: usize, y: usize| code(v * 219.0 + 16.0 + d(x, y, 0), 1.0, 254.0) as u8;
    let chroma8 = |c: f64, x: usize, y: usize, ch: u32| {
        code(c * 224.0 + 128.0 + d(x, y, ch), 1.0, 254.0) as u8
    };
    let luma10 =
        |v: f64, x: usize, y: usize| (code(v * 876.0 + 64.0 + d(x, y, 0), 4.0, 1019.0) as u16) << 6;
    let chroma10 = |c: f64, x: usize, y: usize, ch: u32| {
        (code(c * 896.0 + 512.0 + d(x, y, ch), 4.0, 1019.0) as u16) << 6
    };
    // 8-bit 4:2:0: luma, interleaved CbCr (`420v`, `v0a8`) or planar Cb and
    // Cr (`yuv420p`), and alpha. Planar chroma is split in parallel rows;
    // the bytes are exactly the interleaved plane's every other sample.
    let planes8 = |with_alpha: bool, planar: bool, planes: Vec<Plane>| {
        let mut planes = planes;
        let mut luma_plane = planes.remove(0);
        if planar {
            let mut cb_plane = planes.remove(0);
            let mut cr_plane = planes.remove(0);
            let mut alpha_plane = with_alpha.then(|| planes.remove(0));
            // The conversion's chroma accumulator is interleaved. The planar
            // outputs are separate allocations, so split after the frame's
            // single conversion pass rather than converting anything twice.
            let mut interleaved = vec![0u8; w * h / 2];
            {
                let luma = u8_mut(&mut luma_plane);
                let mut no_alpha = Vec::new();
                let alpha = match alpha_plane.as_mut() {
                    Some(plane) => u8_mut(plane),
                    None => &mut no_alpha,
                };
                planes_420(
                    w,
                    h,
                    with_alpha,
                    &fill,
                    across,
                    down,
                    luma8,
                    chroma8,
                    luma,
                    &mut interleaved,
                    alpha,
                );
            }
            {
                let cb = u8_mut(&mut cb_plane);
                let cr = u8_mut(&mut cr_plane);
                crate::par::planes_with(
                    (cb, w / 2),
                    (cr, w / 2),
                    (&mut [] as &mut [u8], 0),
                    || (),
                    |_, y, cb_row, cr_row, _| {
                        let packed = &interleaved[y * w..(y + 1) * w];
                        for x in 0..w / 2 {
                            cb_row[x] = packed[x * 2];
                            cr_row[x] = packed[x * 2 + 1];
                        }
                    },
                );
            }
            let mut out = vec![luma_plane, cb_plane, cr_plane];
            if let Some(plane) = alpha_plane {
                out.push(plane);
            }
            out
        } else {
            let mut chroma_plane = planes.remove(0);
            let mut alpha_plane = with_alpha.then(|| planes.remove(0));
            {
                let luma = u8_mut(&mut luma_plane);
                let cbcr = u8_mut(&mut chroma_plane);
                let mut no_alpha = Vec::new();
                let alpha = match alpha_plane.as_mut() {
                    Some(plane) => u8_mut(plane),
                    None => &mut no_alpha,
                };
                planes_420(
                    w, h, with_alpha, &fill, across, down, luma8, chroma8, luma, cbcr, alpha,
                );
            }
            let mut out = vec![luma_plane, chroma_plane];
            if let Some(plane) = alpha_plane {
                out.push(plane);
            }
            out
        }
    };
    let planes = prepare_planes(format, frame.width, frame.height, reused);
    let planes = match format {
        InputFormat::Y416 => {
            let mut plane = planes.into_iter().next().expect("y416 has one plane");
            {
                let out = u16_mut(&mut plane);
                crate::par::rows_with(
                    out,
                    w * 4,
                    || (crate::hdr::RowScratch::default(), Vec::new()),
                    |(scratch, hdr_row), y, row| {
                        // An HDR row's transform, over the whole row at once.
                        if tags.is_hdr() {
                            hdr_row.resize(w, ([0.0; 3], 0.0));
                            light.put(
                                y,
                                crate::hdr::output_row(
                                    &frame.rgba[y * w * 4..(y + 1) * w * 4],
                                    params.working,
                                    params.alpha,
                                    tags,
                                    scratch,
                                    hdr_row,
                                ),
                            );
                        }
                        for x in 0..w {
                            let (v, a) = if tags.is_hdr() { hdr_row[x] } else { ycc(x, y) };
                            let o = &mut row[x * 4..x * 4 + 4];
                            o[0] = code(a * 65535.0, 0.0, 65535.0) as u16;
                            o[1] = code(v[0] * 56064.0 + 4096.0 + 16.0 * d(x, y, 0), 256.0, 65264.0)
                                as u16;
                            o[2] =
                                code(v[1] * 57344.0 + 32768.0 + 16.0 * d(x, y, 1), 256.0, 65264.0)
                                    as u16;
                            o[3] =
                                code(v[2] * 57344.0 + 32768.0 + 16.0 * d(x, y, 2), 256.0, 65264.0)
                                    as u16;
                        }
                    },
                );
            }
            vec![plane]
        }
        InputFormat::V216 => {
            let mut plane = planes.into_iter().next().expect("v216 has one plane");
            {
                let out = u16_mut(&mut plane);
                crate::par::rows_with(
                    out,
                    w * 2,
                    || RowCache::new(w),
                    |cache, y, row| {
                        decimate(cache, &fill, y, &[(0, 1.0)], across, w, h);
                        let line = &cache.rows[y & 3];
                        for (t, [cb, cr]) in cache.acc.iter().copied().enumerate() {
                            let (x0, x1) = (2 * t, 2 * t + 1);
                            let o = &mut row[t * 4..t * 4 + 4];
                            o[0] = code(cb * 57344.0 + 32768.0 + 64.0 * d(t, y, 1), 256.0, 65216.0)
                                as u16;
                            o[1] = code(
                                line.luma[x0] * 56064.0 + 4096.0 + 64.0 * d(x0, y, 0),
                                256.0,
                                65216.0,
                            ) as u16;
                            o[2] = code(cr * 57344.0 + 32768.0 + 64.0 * d(t, y, 2), 256.0, 65216.0)
                                as u16;
                            o[3] = code(
                                line.luma[x1] * 56064.0 + 4096.0 + 64.0 * d(x1, y, 0),
                                256.0,
                                65216.0,
                            ) as u16;
                        }
                    },
                );
            }
            vec![plane]
        }
        InputFormat::V420 => planes8(false, false, planes),
        InputFormat::V0a8 => planes8(true, false, planes),
        InputFormat::I420 => planes8(false, true, planes),
        InputFormat::I420a => planes8(true, true, planes),
        InputFormat::X420 => {
            let mut planes = planes.into_iter();
            let mut luma_plane = planes.next().expect("x420 has a luma plane");
            let mut chroma_plane = planes.next().expect("x420 has a chroma plane");
            {
                let luma = u16_mut(&mut luma_plane);
                let cbcr = u16_mut(&mut chroma_plane);
                let mut no_alpha = Vec::new();
                planes_420(
                    w,
                    h,
                    false,
                    &fill,
                    across,
                    down,
                    luma10,
                    chroma10,
                    luma,
                    cbcr,
                    &mut no_alpha,
                );
            }
            vec![luma_plane, chroma_plane]
        }
        InputFormat::Rgba8 | InputFormat::Rgba16 => {
            // Full-range RGB in the output encoding, straight alpha (PNG), never
            // dithered alpha. Opaque outputs are over black with alpha at full.
            let mut plane = planes.into_iter().next().expect("RGBA has one plane");
            let (scale, wide) = match format {
                InputFormat::Rgba8 => (255.0, false),
                _ => (65535.0, true),
            };
            if wide {
                let out = u16_mut(&mut plane);
                crate::par::rows(out, w * 4, |y, row| {
                    for x in 0..w {
                        let q = rgba_quant(frame, params, x, y, scale);
                        for k in 0..4 {
                            row[x * 4 + k] = q[k] as u16;
                        }
                    }
                });
            } else {
                convert_rgba8_into(frame, params, u8_mut(&mut plane))?;
            }
            vec![plane]
        }
    };
    Ok(EncoderInput {
        format,
        width: frame.width,
        height: frame.height,
        planes,
        light: tags.is_hdr().then(|| light.frame(w * h)),
    })
}

/// Decoded values of one encoder-input pixel, normalized, for verification:
/// Y′CbCr formats give (Y′, Cb, Cr, A) with A = 1 when the format has no alpha;
/// RGBA formats give (R, G, B, A) in 0..1.
pub fn sample_ycbcra(input: &EncoderInput, x: usize, y: usize) -> [f64; 4] {
    let w = input.width as usize;
    let y8 = |v: u8| (v as f64 - 16.0) / 219.0;
    let c8 = |v: u8| (v as f64 - 128.0) / 224.0;
    match input.format {
        InputFormat::Y416 => {
            let p = input.planes[0].u16().expect("y416 is 16-bit");
            let i = (y * w + x) * 4;
            [
                (p[i + 1] as f64 - 4096.0) / 56064.0,
                (p[i + 2] as f64 - 32768.0) / 57344.0,
                (p[i + 3] as f64 - 32768.0) / 57344.0,
                p[i] as f64 / 65535.0,
            ]
        }
        InputFormat::V216 => {
            let p = input.planes[0].u16().expect("v216 is 16-bit");
            let i = (y * w + (x & !1)) * 2;
            let yv = if x.is_multiple_of(2) {
                p[i + 1]
            } else {
                p[i + 3]
            };
            [
                (yv as f64 - 4096.0) / 56064.0,
                (p[i] as f64 - 32768.0) / 57344.0,
                (p[i + 2] as f64 - 32768.0) / 57344.0,
                1.0,
            ]
        }
        InputFormat::V420 | InputFormat::V0a8 => {
            let l = input.planes[0].u8().expect("8-bit luma");
            let c = input.planes[1].u8().expect("8-bit chroma");
            let ci = (y / 2) * w + (x / 2) * 2;
            let a = match input.format {
                InputFormat::V0a8 => {
                    input.planes[2].u8().expect("8-bit alpha")[y * w + x] as f64 / 255.0
                }
                _ => 1.0,
            };
            [y8(l[y * w + x]), c8(c[ci]), c8(c[ci + 1]), a]
        }
        InputFormat::X420 => {
            let l = input.planes[0].u16().expect("x420 is 16-bit");
            let c = input.planes[1].u16().expect("x420 is 16-bit");
            let ci = (y / 2) * w + (x / 2) * 2;
            [
                ((l[y * w + x] >> 6) as f64 - 64.0) / 876.0,
                ((c[ci] >> 6) as f64 - 512.0) / 896.0,
                ((c[ci + 1] >> 6) as f64 - 512.0) / 896.0,
                1.0,
            ]
        }
        InputFormat::I420 | InputFormat::I420a => {
            let l = input.planes[0].u8().expect("8-bit luma");
            let cb = input.planes[1].u8().expect("8-bit chroma");
            let cr = input.planes[2].u8().expect("8-bit chroma");
            let ci = (y / 2) * (w / 2) + x / 2;
            let a = match input.format {
                InputFormat::I420a => {
                    input.planes[3].u8().expect("8-bit alpha")[y * w + x] as f64 / 255.0
                }
                _ => 1.0,
            };
            [y8(l[y * w + x]), c8(cb[ci]), c8(cr[ci]), a]
        }
        InputFormat::Rgba8 => {
            let p = input.planes[0].u8().expect("8-bit RGBA");
            let i = (y * w + x) * 4;
            [0, 1, 2, 3].map(|k| p[i + k] as f64 / 255.0)
        }
        InputFormat::Rgba16 => {
            let p = input.planes[0].u16().expect("16-bit RGBA");
            let i = (y * w + x) * 4;
            [0, 1, 2, 3].map(|k| p[i + k] as f64 / 65535.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SDR delivery rule, independently: each straight channel clipped.
    fn delivered(c: [f64; 3]) -> [f64; 3] {
        c.map(|v| v.clamp(0.0, 1.0))
    }

    #[test]
    fn srgb8_boundary_clips_straight_rgb_before_alpha_and_rounding() {
        let source = [0.6f32, -0.1, 0.2, 0.5];
        let straight = [
            f64::from(source[0]) / f64::from(source[3]),
            f64::from(source[1]) / f64::from(source[3]),
            f64::from(source[2]) / f64::from(source[3]),
        ];
        let mapped = delivered(straight);
        let quantize = |v: f64| (v * 255.0).round_ties_even().clamp(0.0, 255.0) as u8;
        let straight_bytes = rgba8_pixel(
            source,
            WorkingEncoding::Standard,
            AlphaOutput::Straight,
            ColorTags::SrgbImage,
            [0.0; 3],
        );
        for ch in 0..3 {
            assert!(straight_bytes[ch].abs_diff(quantize(mapped[ch])) <= 1);
        }
        assert_eq!(straight_bytes[3], 128);
        let premultiplied_bytes = rgba8_pixel(
            source,
            WorkingEncoding::Standard,
            AlphaOutput::Premultiplied,
            ColorTags::SrgbImage,
            [0.0; 3],
        );
        for ch in 0..3 {
            assert!(premultiplied_bytes[ch].abs_diff(quantize(mapped[ch] * 0.5)) <= 1);
        }
        assert_eq!(premultiplied_bytes[3], 128);
        let opaque = rgba8_pixel(
            source,
            WorkingEncoding::Standard,
            AlphaOutput::None,
            ColorTags::SrgbImage,
            [0.0; 3],
        );
        let over_black = delivered([source[0], source[1], source[2]].map(f64::from));
        for ch in 0..3 {
            assert!(opaque[ch].abs_diff(quantize(over_black[ch])) <= 1);
        }
        assert_eq!(opaque[3], 255);
    }

    #[test]
    fn rgb16_output_keeps_its_separate_non_css_boundary() {
        let pixel = [1.2f32, -0.2, 0.4, 1.0];
        let frame = WorkingFrame {
            width: 1,
            height: 1,
            rgba: &pixel,
        };
        let result = convert(
            &frame,
            InputFormat::Rgba16,
            &params(AlphaOutput::None, false),
        )
        .unwrap();
        let rgb = result.planes[0].u16().unwrap();
        assert_eq!(rgb[0], 65535);
        assert_eq!(rgb[1], 0);
        assert_eq!(
            rgb[2],
            (f64::from(pixel[2]) * 65535.0).round_ties_even() as u16
        );
    }

    #[test]
    fn bt709_tags_label_the_same_codes() {
        // Transfer 1 and transfer 13 tag the same display-encoded codes:
        // "Rec.709 (1-1-1)" retags, it never re-encodes (code 0.5 stays 0.5).
        for (source, alpha) in [
            ([0.6f32, -0.1, 0.2, 0.5], AlphaOutput::Straight),
            ([0.6, -0.1, 0.2, 0.5], AlphaOutput::Premultiplied),
            ([0.25, 0.5, 0.75, 1.0], AlphaOutput::None),
        ] {
            let bytes =
                |tags| rgba8_pixel(source, WorkingEncoding::Standard, alpha, tags, [0.0; 3]);
            assert_eq!(bytes(ColorTags::Rec709Image), bytes(ColorTags::SrgbImage));
            assert_eq!(
                bytes(ColorTags::Rec709Broadcast),
                bytes(ColorTags::Rec709QuickTime)
            );
        }
        let f = frame(4, 2, |x, _| [x as f32 / 4.0, 0.5, 0.75, 1.0]);
        let wf = WorkingFrame {
            width: 4,
            height: 2,
            rgba: &f,
        };
        for format in [InputFormat::V420, InputFormat::V216, InputFormat::Y416] {
            let with = |tags| {
                convert(
                    &wf,
                    format,
                    &ConvertParams {
                        tags,
                        ..params(AlphaOutput::None, false)
                    },
                )
                .unwrap()
                .planes
            };
            assert_eq!(
                with(ColorTags::Rec709Broadcast),
                with(ColorTags::Rec709QuickTime)
            );
        }
        let mid = convert(
            &WorkingFrame {
                width: 2,
                height: 2,
                rgba: &[0.5, 0.5, 0.5, 1.0].repeat(4),
            },
            InputFormat::V216,
            &ConvertParams {
                tags: ColorTags::Rec709Broadcast,
                ..params(AlphaOutput::None, false)
            },
        )
        .unwrap();
        assert_eq!(
            mid.planes[0].u16().unwrap()[1],
            ((0.5f64 * 876.0 + 64.0).round() as u16) << 6
        );
    }

    #[test]
    fn transparent_png_unpremultiplies_the_working_floats() {
        // Straight RGB is the premultiplied float divided by alpha while
        // still extended, then clipped by the delivery rule and rounded once.
        // The reference clip is independent of pm_color.
        for values in [
            [0.2f32, 0.1, 0.0, 0.5],
            [0.0003, 0.0006, 0.0009, 0.003],
            [0.7, 0.0, 0.0, 0.5],
            [0.2, 0.4, 0.6, 1.0],
        ] {
            let frame = WorkingFrame {
                width: 1,
                height: 1,
                rgba: &values,
            };
            let p = params(AlphaOutput::Straight, false);
            let byte = convert(&frame, InputFormat::Rgba8, &p).unwrap();
            let a = f64::from(values[3]);
            let straight = [values[0], values[1], values[2]].map(|v| f64::from(v) / a);
            let mapped = delivered(straight);
            let expected = mapped.map(|v| (v * 255.0).round_ties_even() as u8);
            assert_eq!(
                byte.planes[0].u8().unwrap(),
                &[
                    expected[0],
                    expected[1],
                    expected[2],
                    (a * 255.0).round_ties_even() as u8
                ],
                "{values:?}"
            );
        }
    }

    fn frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 4]) -> Vec<f32> {
        let f = &f;
        (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| f(x, y)))
            .collect::<Vec<_>>()
    }

    fn params(alpha: AlphaOutput, dither: bool) -> ConvertParams {
        ConvertParams {
            working: WorkingEncoding::Standard,
            alpha,
            tags: ColorTags::Rec709QuickTime,
            dither,
            frame: 0,
        }
    }

    #[test]
    fn reused_planes_write_every_sample_bit_exactly() {
        let f = frame(34, 18, |x, y| {
            let n = ((x * 17 + y * 31) % 97) as f32 / 96.0;
            [
                n * 1.2 - 0.1,
                (x as f32 / 33.0) * 0.9,
                (y as f32 / 17.0) * 1.1 - 0.05,
                if (x + y) % 5 == 0 { 0.5 } else { 1.0 },
            ]
        });
        let wf = WorkingFrame {
            width: 34,
            height: 18,
            rgba: &f,
        };
        for format in [
            InputFormat::Y416,
            InputFormat::V216,
            InputFormat::V420,
            InputFormat::V0a8,
            InputFormat::I420,
            InputFormat::I420a,
            InputFormat::X420,
            InputFormat::Rgba8,
            InputFormat::Rgba16,
        ] {
            let alpha = if matches!(
                format,
                InputFormat::V0a8 | InputFormat::I420a | InputFormat::Rgba8 | InputFormat::Rgba16
            ) {
                AlphaOutput::Straight
            } else {
                AlphaOutput::None
            };
            for dither in [false, true] {
                let params = params(alpha, dither);
                let fresh =
                    convert_tagged(&wf, format, &params, params.tags, Chroma::Filtered).unwrap();
                let mut poisoned = fresh.planes.clone();
                for plane in &mut poisoned {
                    match &mut plane.data {
                        PlaneData::U8(v) => v.iter_mut().for_each(|b| *b ^= 0xa5),
                        PlaneData::U16(v) => v.iter_mut().for_each(|b| *b ^= 0x5aa5),
                    }
                }
                let reused = convert_tagged_reusing(
                    &wf,
                    format,
                    &params,
                    params.tags,
                    Chroma::Filtered,
                    poisoned,
                )
                .unwrap();
                assert_eq!(reused, fresh, "{format:?} dither {dither}");
            }
        }

        // Independently of the reuse path, planar chroma is the interleaved
        // chroma plane's even and odd samples on every row.
        let params = params(AlphaOutput::Straight, false);
        let interleaved = convert_tagged(
            &wf,
            InputFormat::V0a8,
            &params,
            params.tags,
            Chroma::Filtered,
        )
        .unwrap();
        let planar = convert_tagged(
            &wf,
            InputFormat::I420a,
            &params,
            params.tags,
            Chroma::Filtered,
        )
        .unwrap();
        assert_eq!(planar.planes[0], interleaved.planes[0], "luma");
        assert_eq!(planar.planes[3], interleaved.planes[2], "alpha");
        let packed = interleaved.planes[1].u8().unwrap();
        let cb = planar.planes[1].u8().unwrap();
        let cr = planar.planes[2].u8().unwrap();
        assert_eq!(cb.len() * 2, packed.len());
        for i in 0..cb.len() {
            assert_eq!(
                (cb[i], cr[i]),
                (packed[2 * i], packed[2 * i + 1]),
                "chroma {i}"
            );
        }
    }

    #[test]
    fn reusable_rgba8_matches_convert_for_modes_and_special_values() {
        let values = [
            0.0,
            0.0,
            0.0,
            0.0,
            0.2,
            0.1,
            0.0,
            0.5,
            0.0003,
            0.0006,
            0.0009,
            0.003,
            -0.25,
            1.25,
            0.5,
            1.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            0.5,
            -0.0,
            1.0,
            f32::INFINITY,
            1.0,
            0.0,
            0.0,
            1.0 / 8192.0,
            0.7,
            0.0,
            0.0,
            0.5,
        ];
        let frame = WorkingFrame {
            width: 4,
            height: 2,
            rgba: &values,
        };
        let mut reused = vec![0xaa; 128];
        for working in [WorkingEncoding::Standard, WorkingEncoding::Linear] {
            for alpha in [
                AlphaOutput::None,
                AlphaOutput::Straight,
                AlphaOutput::Premultiplied,
            ] {
                for dither in [false, true] {
                    let params = ConvertParams {
                        working,
                        alpha,
                        tags: ColorTags::Rec709QuickTime,
                        dither,
                        frame: 37,
                    };
                    let expected = convert(&frame, InputFormat::Rgba8, &params).unwrap();
                    convert_rgba8_into(&frame, &params, &mut reused).unwrap();
                    assert_eq!(
                        reused.as_slice(),
                        expected.planes[0].u8().unwrap(),
                        "{params:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn reusable_rgba8_resizes_and_rejects_invalid_frames_without_changing_buffer() {
        let mut out = Vec::with_capacity(128);
        let allocation = out.as_ptr();
        let params = params(AlphaOutput::Straight, false);
        for (width, height, pixel) in [(2, 2, 0.2), (4, 3, 0.8), (1, 1, 0.4)] {
            let values = [pixel, pixel * 0.5, 0.0, 0.5].repeat((width * height) as usize);
            let frame = WorkingFrame {
                width,
                height,
                rgba: &values,
            };
            convert_rgba8_into(&frame, &params, &mut out).unwrap();
            assert_eq!(out.len(), (width * height * 4) as usize);
            assert_eq!(out.as_ptr(), allocation);
            assert_eq!(
                out.as_slice(),
                convert(&frame, InputFormat::Rgba8, &params).unwrap().planes[0]
                    .u8()
                    .unwrap()
            );
        }
        let before = out.clone();
        for (width, height, values) in [(0, 1, vec![]), (2, 2, vec![0.0; 15])] {
            let frame = WorkingFrame {
                width,
                height,
                rgba: &values,
            };
            assert!(matches!(
                convert_rgba8_into(&frame, &params, &mut out),
                Err(Error::InvalidFrame(_))
            ));
            assert_eq!(out, before);
        }
        let mut hdr = params;
        hdr.tags = ColorTags::Rec2100Pq {
            white_nits: 203,
            metadata: None,
        };
        assert!(matches!(
            convert_rgba8_into(
                &WorkingFrame {
                    width: 1,
                    height: 1,
                    rgba: &[1.0; 4]
                },
                &hdr,
                &mut out
            ),
            Err(Error::InvalidSpec(_))
        ));
        assert_eq!(out, before);
    }

    #[test]
    fn e_curve_round_trips_and_extends_to_all_reals() {
        for i in -100..=200 {
            let x = i as f64 / 100.0;
            assert!((e_decode(e_encode(x)) - x).abs() < 1e-12, "{x}");
        }
        assert!((e_encode(0.5) - 0.735_357).abs() < 1e-6);
        assert_eq!(e_encode(-0.5), -e_encode(0.5));
    }

    #[test]
    fn matrix_round_trips() {
        for c in [[1.0, 0.0, 0.0], [0.2, 0.5, 0.9], [-0.1, 1.2, 0.3]] {
            let v = rgb_to_ycbcr(c);
            let back = ycbcr_to_rgb(v[0], v[1], v[2]);
            for i in 0..3 {
                assert!((back[i] - c[i]).abs() < 1e-12);
            }
        }
    }

    /// Black, white and the primaries land on the textbook Rec.709 codes.
    #[test]
    fn reference_codes_at_8_10_and_12_bits() {
        let colors: [[f32; 4]; 3] = [
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
        ];
        let f = frame(2, 2, |x, y| colors[((x + y) as usize).min(2)]);
        let wf = WorkingFrame {
            width: 2,
            height: 2,
            rgba: &f,
        };
        let v420 = convert(&wf, InputFormat::V420, &params(AlphaOutput::None, false)).unwrap();
        // (0,0) black, (1,0) white, (1,1) red.
        assert_eq!(v420.planes[0].u8().unwrap(), &[16, 235, 235, 63]);
        let y416 = convert(&wf, InputFormat::Y416, &params(AlphaOutput::None, false)).unwrap();
        let p = y416.planes[0].u16().unwrap();
        assert_eq!(&p[0..4], &[65535, 4096, 32768, 32768]);
        assert_eq!(&p[4..8], &[65535, 60160, 32768, 32768]);
        // Red at 12 bits: Y′ 0.2126 → 16 + 219·16·0.2126 → 1004.9 (×16 = 16079.9 → 16080).
        let red = &p[12..16];
        assert_eq!(
            red[1],
            (0.2126f64 * 56064.0 + 4096.0).round_ties_even() as u16
        );
        assert_eq!(red[3], 61440, "Cr of pure red is +0.5: 12-bit 3840 × 16");
        let v216 = convert(&wf, InputFormat::V216, &params(AlphaOutput::None, false)).unwrap();
        let p = v216.planes[0].u16().unwrap();
        // Row 0: black (co-sited chroma) and white.
        assert_eq!(&p[0..4], &[32768, 4096, 32768, 60160]);
    }

    #[test]
    fn values_on_the_output_grid_survive_dither_and_neutral_stays_neutral() {
        // Every 8-bit luma code 16..=235 as a grey, set exactly.
        for code8 in 16..=235u32 {
            let yv = (code8 as f64 - 16.0) / 219.0;
            let f = frame(64, 64, |_, _| {
                let v = yv as f32;
                [v, v, v, 1.0]
            });
            let wf = WorkingFrame {
                width: 64,
                height: 64,
                rgba: &f,
            };
            for frame_index in 0..2 {
                let out = convert(
                    &wf,
                    InputFormat::V420,
                    &ConvertParams {
                        frame: frame_index,
                        ..params(AlphaOutput::None, true)
                    },
                )
                .unwrap();
                assert!(
                    out.planes[0]
                        .u8()
                        .unwrap()
                        .iter()
                        .all(|&v| v as u32 == code8),
                    "code {code8}"
                );
                assert!(
                    out.planes[1].u8().unwrap().iter().all(|&v| v == 128),
                    "neutral chroma at code {code8}"
                );
            }
        }
    }

    /// The bit-depth bar's dither clause as S2 measured it: on a shallow ramp (0.40 to
    /// 0.42 over 1,920 columns), 16-column windows of the column means over 64 rows are
    /// within 0.05 CV of ideal with dither (S2: 0.009), and not without (S2: 0.48).
    #[test]
    fn dither_removes_banding_on_a_shallow_ramp() {
        let (w, h) = (1920u32, 64u32);
        let ideal = |x: usize| (0.40 + 0.02 * x as f64 / (w - 1) as f64) * 219.0 + 16.0;
        let f = frame(w, h, |x, _| {
            let v = (0.40 + 0.02 * x as f64 / (w - 1) as f64) as f32;
            [v, v, v, 1.0]
        });
        let wf = WorkingFrame {
            width: w,
            height: h,
            rgba: &f,
        };
        let worst = |dither: bool| {
            let out = convert(&wf, InputFormat::V420, &params(AlphaOutput::None, dither)).unwrap();
            let l = out.planes[0].u8().unwrap();
            let column: Vec<f64> = (0..w as usize)
                .map(|x| {
                    (0..h as usize)
                        .map(|y| l[y * w as usize + x] as f64)
                        .sum::<f64>()
                        / h as f64
                })
                .collect();
            (0..w as usize - 16)
                .map(|x0| {
                    let got = column[x0..x0 + 16].iter().sum::<f64>() / 16.0;
                    let want = (x0..x0 + 16).map(ideal).sum::<f64>() / 16.0;
                    (got - want).abs()
                })
                .fold(0.0, f64::max)
        };
        let (on, off) = (worst(true), worst(false));
        assert!(off > 0.4, "undithered banding {off}");
        assert!(on < 0.05, "dithered window error {on}");
    }

    #[test]
    fn dither_is_deterministic_and_never_touches_alpha() {
        let f = frame(64, 64, |x, y| {
            let a = (x + y) as f32 / 126.0;
            [0.3 * a, 0.6 * a, 0.2 * a, a]
        });
        let wf = WorkingFrame {
            width: 64,
            height: 64,
            rgba: &f,
        };
        let p = |frame| ConvertParams {
            frame,
            ..params(AlphaOutput::Straight, true)
        };
        let a = convert(&wf, InputFormat::Y416, &p(3)).unwrap();
        assert_eq!(a, convert(&wf, InputFormat::Y416, &p(3)).unwrap());
        assert_ne!(a, convert(&wf, InputFormat::Y416, &p(4)).unwrap());
        let undithered = convert(
            &wf,
            InputFormat::Y416,
            &params(AlphaOutput::Straight, false),
        )
        .unwrap();
        let (pa, pu) = (
            a.planes[0].u16().unwrap(),
            undithered.planes[0].u16().unwrap(),
        );
        for i in (0..pa.len()).step_by(4) {
            assert_eq!(pa[i], pu[i], "alpha sample {i}");
        }
    }

    #[test]
    fn alpha_modes() {
        // 50% alpha, premultiplied red.
        let px = [0.5f32, 0.0, 0.0, 0.5];
        let (c, a) = output_rgba(px, WorkingEncoding::Standard, AlphaOutput::Straight);
        assert_eq!((c, a), ([1.0, 0.0, 0.0], 0.5));
        let (c, _) = output_rgba(px, WorkingEncoding::Standard, AlphaOutput::Premultiplied);
        assert_eq!(c, [0.5, 0.0, 0.0]);
        let (c, a) = output_rgba(px, WorkingEncoding::Standard, AlphaOutput::None);
        assert_eq!((c, a), ([0.5, 0.0, 0.0], 1.0));
        // Linear working values: E after unpremultiplying, premultiplied again in E.
        let lin = [0.25f32, 0.0, 0.0, 0.5];
        let (c, _) = output_rgba(lin, WorkingEncoding::Linear, AlphaOutput::Premultiplied);
        assert!((c[0] - e_encode(0.5) * 0.5).abs() < 1e-12);
        // Below the guard, color is dropped.
        let (c, a) = output_rgba(
            [1e-5, 1e-5, 1e-5, 1e-4],
            WorkingEncoding::Standard,
            AlphaOutput::Straight,
        );
        assert_eq!(c, [0.0; 3]);
        assert!((a - 1e-4).abs() < 1e-9);
    }

    #[test]
    fn codable_superwhites_pass_and_uncodable_light_takes_the_delivery_rule() {
        // Twice white and half below black can't be coded: the delivery rule
        // makes them nominal white and black. A superwhite the stream can
        // code (1.05) is carried as untouched footage's is.
        let f = frame(4, 2, |x, _| match x {
            0 => [-0.5, -0.5, -0.5, 1.0],
            1 => [2.0, 2.0, 2.0, 1.0],
            _ => [1.05, 1.05, 1.05, 1.0],
        });
        let wf = WorkingFrame {
            width: 4,
            height: 2,
            rgba: &f,
        };
        let v = convert(&wf, InputFormat::V420, &params(AlphaOutput::None, false)).unwrap();
        assert_eq!(&v.planes[0].u8().unwrap()[..3], &[16, 235, 246]);
        let v = convert(&wf, InputFormat::V216, &params(AlphaOutput::None, false)).unwrap();
        assert_eq!(v.planes[0].u16().unwrap()[1], 64 << 6);
        assert_eq!(v.planes[0].u16().unwrap()[3], 940 << 6);
        let v = convert(&wf, InputFormat::Y416, &params(AlphaOutput::None, false)).unwrap();
        assert_eq!(v.planes[0].u16().unwrap()[1], 4096);
        assert_eq!(v.planes[0].u16().unwrap()[5], 60160);
    }

    #[test]
    fn chroma_siting_and_sampling_round_trip() {
        // Distinct colors per pixel: 4:2:2 takes the even column; 4:2:0 with two rows
        // (clamped taps) averages them.
        let f = frame(4, 2, |x, y| [x as f32 / 4.0, y as f32 / 2.0, 0.25, 1.0]);
        let wf = WorkingFrame {
            width: 4,
            height: 2,
            rgba: &f,
        };
        let v216 = convert(&wf, InputFormat::V216, &params(AlphaOutput::None, false)).unwrap();
        let s = sample_ycbcra(&v216, 1, 0);
        let even = rgb_to_ycbcr([0.0, 0.0, 0.25]);
        assert!(
            (s[1] - even[1]).abs() < 1e-4,
            "odd pixel carries the co-sited chroma"
        );
        let v420 = convert(&wf, InputFormat::V420, &params(AlphaOutput::None, false)).unwrap();
        let s = sample_ycbcra(&v420, 2, 1);
        let mean = (rgb_to_ycbcr([0.5, 0.0, 0.25])[2] + rgb_to_ycbcr([0.5, 0.5, 0.25])[2]) / 2.0;
        assert!((s[2] - mean).abs() < 0.5 / 224.0 + 1e-9);
        assert!(v420.validate().is_ok() && v216.validate().is_ok());
        assert!(
            convert(
                &WorkingFrame {
                    width: 3,
                    height: 2,
                    rgba: &[0.0; 24]
                },
                InputFormat::V216,
                &params(AlphaOutput::None, false)
            )
            .is_err()
        );
    }

    /// The 10-bit, alpha, planar, and RGBA inputs agree with the 8-bit
    /// interleaved reference and land on their textbook codes.
    #[test]
    fn hevc_vpx_and_png_inputs() {
        let colors: [[f32; 4]; 4] = [
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [0.5, 0.0, 0.0, 0.5],
            [0.0, 0.0, 0.0, 0.0],
        ];
        let f = frame(4, 4, |x, y| colors[((x / 2) + 2 * (y / 2)) as usize]);
        let wf = WorkingFrame {
            width: 4,
            height: 4,
            rgba: &f,
        };
        let opaque = params(AlphaOutput::None, false);
        let x420 = convert(&wf, InputFormat::X420, &opaque).unwrap();
        assert!(x420.validate().is_ok());
        let l = x420.planes[0].u16().unwrap();
        assert_eq!(l[0], 64 << 6, "10-bit black");
        assert_eq!(l[2], 940 << 6, "10-bit white");
        assert!(l.iter().all(|v| v & 0x3f == 0), "MSB-aligned");
        assert_eq!(
            x420.planes[1].u16().unwrap()[2],
            512 << 6,
            "neutral chroma (white over black column)"
        );

        let v420 = convert(&wf, InputFormat::V420, &opaque).unwrap();
        let i420 = convert(&wf, InputFormat::I420, &opaque).unwrap();
        assert!(i420.validate().is_ok());
        assert_eq!(v420.planes[0], i420.planes[0], "same luma");
        let inter = v420.planes[1].u8().unwrap();
        let (cb, cr) = (i420.planes[1].u8().unwrap(), i420.planes[2].u8().unwrap());
        for i in 0..cb.len() {
            assert_eq!(
                (inter[2 * i], inter[2 * i + 1]),
                (cb[i], cr[i]),
                "chroma {i}"
            );
        }

        let straight = params(AlphaOutput::Straight, false);
        let v0a8 = convert(&wf, InputFormat::V0a8, &straight).unwrap();
        let i420a = convert(&wf, InputFormat::I420a, &straight).unwrap();
        assert!(v0a8.validate().is_ok() && i420a.validate().is_ok());
        let a = v0a8.planes[2].u8().unwrap();
        assert_eq!(
            (a[0], a[8], a[10]),
            (255, 128, 0),
            "alpha full range, 0.5 → 128"
        );
        assert_eq!(v0a8.planes[2], i420a.planes[3]);
        // Straight red under 50% alpha is full red.
        let red = sample_ycbcra(&v0a8, 0, 2);
        assert!((red[0] - KR).abs() < 0.5 / 219.0, "{red:?}");

        let rgba8 = convert(&wf, InputFormat::Rgba8, &straight).unwrap();
        let p = rgba8.planes[0].u8().unwrap();
        assert_eq!(&p[0..4], &[0, 0, 0, 255]);
        assert_eq!(&p[8..12], &[255, 255, 255, 255]);
        let at = |x: usize, y: usize| (y * 4 + x) * 4;
        assert_eq!(
            &p[at(0, 2)..at(0, 2) + 4],
            &[255, 0, 0, 128],
            "straight red"
        );
        assert_eq!(&p[at(2, 2)..at(2, 2) + 4], &[0, 0, 0, 0]);
        let rgba16 = convert(&wf, InputFormat::Rgba16, &opaque).unwrap();
        let q = rgba16.planes[0].u16().unwrap();
        assert_eq!(
            &q[at(0, 2)..at(0, 2) + 4],
            &[32768, 0, 0, 65535],
            "over black"
        );
        // PNG takes any size; subsampled inputs refuse odd sizes.
        let odd = frame(3, 3, |_, _| [0.25, 0.5, 0.75, 1.0]);
        let owf = WorkingFrame {
            width: 3,
            height: 3,
            rgba: &odd,
        };
        assert!(convert(&owf, InputFormat::Rgba16, &opaque).is_ok());
        assert!(convert(&owf, InputFormat::I420, &opaque).is_err());
        assert!(convert(&owf, InputFormat::Y416, &opaque).is_ok());
    }

    /// Dither leaves every value on the 8-bit RGB grid where it is and never
    /// touches alpha, and the 10-bit Y′CbCr grid the same.
    #[test]
    fn dither_keeps_grid_values_in_rgb_and_10_bit() {
        for code8 in [0u32, 1, 17, 128, 254, 255] {
            let v = code8 as f32 / 255.0;
            let f = frame(32, 32, |_, _| [v, v, v, 1.0]);
            let wf = WorkingFrame {
                width: 32,
                height: 32,
                rgba: &f,
            };
            let out = convert(&wf, InputFormat::Rgba8, &params(AlphaOutput::None, true)).unwrap();
            assert!(
                out.planes[0]
                    .u8()
                    .unwrap()
                    .chunks_exact(4)
                    .all(|p| p == [code8 as u8, code8 as u8, code8 as u8, 255]),
                "RGB code {code8}"
            );
        }
        for code10 in [64u32, 65, 500, 939, 940] {
            let v = ((code10 as f64 - 64.0) / 876.0) as f32;
            let f = frame(32, 32, |_, _| [v, v, v, 1.0]);
            let wf = WorkingFrame {
                width: 32,
                height: 32,
                rgba: &f,
            };
            let out = convert(&wf, InputFormat::X420, &params(AlphaOutput::None, true)).unwrap();
            assert!(
                out.planes[0]
                    .u16()
                    .unwrap()
                    .iter()
                    .all(|&s| s >> 6 == code10 as u16),
                "10-bit luma {code10}"
            );
            assert!(out.planes[1].u16().unwrap().iter().all(|&s| s >> 6 == 512));
        }
    }
}
