//! Word times from the sound itself: a wav2vec2 CTC model (English letters,
//! `facebook/wav2vec2-base-960h`, Apache-2.0) reads 20 ms frames of the
//! audio, and a Viterbi pass fits the transcript's letters to those frames.
//! Any speech model's words come out timed to the letter: text-only models
//! get real word times, and word-timed ones lose their drift.
//!
//! Two guards keep a word on its sound: letters more than 0.3 s apart were
//! found in a pause (the word starts at the letters that are together), and a
//! word after a pause starts where the sound rises above that pause.
//!
//! The model runs on the CPU through Accelerate's matrix multiply, in 15 s
//! windows with a second of context each side. Everything here blocks.
use crate::pipeline::Word;
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// Samples per model frame (20 ms at 16 kHz).
const HOP: usize = 320;
const FRAME_SECONDS: f64 = 0.02;
const BLANK: usize = 0;
/// `vocab.json`: `<pad>` `<s>` `</s>` `<unk>` `|`, then these from 5.
const LETTERS: &str = "ETAONIHSRDLUMWCFGYPBVK'XJQZ";
const CLASSES: usize = 32;
const HIDDEN: usize = 768;
const HEADS: usize = 12;
const LAYERS: usize = 12;
const CONV: [(usize, usize); 7] = [(10, 5), (3, 2), (3, 2), (3, 2), (3, 2), (2, 2), (2, 2)];
/// Seconds of audio inferred at once, and the context kept on each side.
const WINDOW_SECONDS: f64 = 15.;
const CONTEXT_SECONDS: f64 = 1.;
/// Letters further apart than this were found in a pause.
const MAX_LETTER_GAP: f64 = 0.3;
/// A word this long after the one before starts at the sound's rise.
const SNAP_PAUSE: f64 = 0.12;

#[cfg(target_os = "macos")]
#[allow(non_snake_case)]
mod blas {
    #[link(name = "Accelerate", kind = "framework")]
    unsafe extern "C" {
        pub fn cblas_sgemm(
            order: i32,
            ta: i32,
            tb: i32,
            m: i32,
            n: i32,
            k: i32,
            alpha: f32,
            a: *const f32,
            lda: i32,
            b: *const f32,
            ldb: i32,
            beta: f32,
            c: *mut f32,
            ldc: i32,
        );
    }
}
/// Accelerate's call for the ways it is asked here: rows first, `a` as it is,
/// `b` as it is (111) or turned (112).
#[cfg(not(target_os = "macos"))]
mod blas {
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn cblas_sgemm(
        _order: i32,
        _ta: i32,
        tb: i32,
        m: i32,
        n: i32,
        k: i32,
        alpha: f32,
        a: *const f32,
        lda: i32,
        b: *const f32,
        ldb: i32,
        beta: f32,
        c: *mut f32,
        ldc: i32,
    ) {
        let (down, across) = if tb == 112 { (1, ldb) } else { (ldb, 1) };
        unsafe {
            matrixmultiply::sgemm(
                m as usize, k as usize, n as usize, alpha, a, lda as isize, 1, b, down as isize,
                across as isize, beta, c, ldc as isize, 1,
            );
        }
    }
}
// Accelerate schedules its own work. On Linux matrixmultiply selects
// AVX-512 or AVX2/FMA at runtime but works on one thread. Share a bounded
// pool across jobs, leaving cores for playback, the UI and recognition.
#[cfg(target_os = "linux")]
fn workers() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let n = std::thread::available_parallelism().ok()?.get().saturating_sub(2).min(8);
        if n < 2 {
            return None;
        }
        rayon::ThreadPoolBuilder::new().num_threads(n).build().ok()
    }).as_ref()
}

/// Disjoint rows, in consecutive blocks. The last can be short.
fn blocks<T: Send>(out: &mut [T], width: usize, grain: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    #[cfg(target_os = "linux")]
    if out.len() > width * grain && let Some(pool) = workers() {
        use rayon::prelude::*;
        let rows = (out.len() / width).div_ceil(pool.current_num_threads()).next_multiple_of(grain);
        let work = &f;
        pool.install(|| {
            out.par_chunks_mut(rows * width).enumerate().for_each(|(i, part)| work(i * rows, part));
        });
        return;
    }
    let _ = (width, grain);
    f(0, out);
}

/// `c[m×n] = a[m×k] · bᵀ` with `b` stored `[n×k]` (a PyTorch weight), row-major.
fn matmul_t(a: &[f32], b: &[f32], m: usize, n: usize, k: usize, c: &mut [f32]) {
    debug_assert!(a.len() >= m * k && b.len() >= n * k && c.len() >= m * n);
    if m == 0 {
        return;
    }
    if cfg!(target_os = "linux") && m * n * k >= 32_000_000 {
        blocks(&mut c[..m * n], n, 16, |start, rows| {
            product(&a[start * k..], b, rows.len() / n, n, k, rows);
        });
    } else {
        product(a, b, m, n, k, c);
    }
}
fn product(a: &[f32], b: &[f32], m: usize, n: usize, k: usize, c: &mut [f32]) {
    // SAFETY: the slices hold the sizes asserted above; Accelerate reads a and
    // b and writes c within them.
    unsafe {
        blas::cblas_sgemm(
            101, 111, 112, m as i32, n as i32, k as i32, 1., a.as_ptr(), k as i32, b.as_ptr(),
            k as i32, 0., c.as_mut_ptr(), n as i32,
        );
    }
}
/// `c[m×n] += a[m×n] · bᵀ` with `b` stored `[n×n]`, the rows of `a` and `c`
/// `stride` apart.
fn add_matmul_t(a: &[f32], b: &[f32], m: usize, n: usize, stride: usize, c: &mut [f32]) {
    if m == 0 {
        return;
    }
    let reach = (m - 1) * stride + n;
    assert!(a.len() >= reach && b.len() >= n * n && c.len() >= reach);
    // SAFETY: as in `matmul_t`, the last row ending at `reach`.
    unsafe {
        blas::cblas_sgemm(
            101, 111, 112, m as i32, n as i32, n as i32, 1., a.as_ptr(), stride as i32, b.as_ptr(),
            n as i32, 1., c.as_mut_ptr(), stride as i32,
        );
    }
}
/// A PyTorch convolution's weights `[out × channel × tap]` in the order the
/// frames are read, `[out × tap × channel]`: a window is then one copy.
fn as_read(w: &[f32], channels: usize, taps: usize) -> Vec<f32> {
    let mut out = vec![0f32; w.len()];
    for (from, to) in w.chunks_exact(channels * taps).zip(out.chunks_exact_mut(channels * taps)) {
        for c in 0..channels {
            for tap in 0..taps {
                to[tap * channels + c] = from[c * taps + tap];
            }
        }
    }
    out
}
/// `c[m×n] = a[m×k] · b[k×n]`, row-major.
fn matmul(a: &[f32], b: &[f32], m: usize, n: usize, k: usize, c: &mut [f32]) {
    debug_assert!(a.len() >= m * k && b.len() >= k * n && c.len() >= m * n);
    if m == 0 {
        return;
    }
    // SAFETY: as in `matmul_t`.
    unsafe {
        blas::cblas_sgemm(
            101, 111, 111, m as i32, n as i32, k as i32, 1., a.as_ptr(), k as i32, b.as_ptr(),
            n as i32, 0., c.as_mut_ptr(), n as i32,
        );
    }
}
// On baseline x86 each mul_add can be a call out to fmaf. Specialise the
// whole loop, so its arithmetic can be vectorised without requiring AVX2
// at startup. Apple silicon already has fused multiply-add.
macro_rules! vector_loop {
    ($name:ident, $body:ident($($arg:ident: $ty:ty),+)) => {
        fn $name($($arg: $ty),+) {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                #[target_feature(enable = "avx2,fma")]
                unsafe fn vector($($arg: $ty),+) {
                    $body::<true>($($arg),+)
                }
                if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
                    // SAFETY: both features were detected on this processor.
                    return unsafe { vector($($arg),+) };
                }
                $body::<false>($($arg),+)
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            $body::<true>($($arg),+)
        }
    };
}

#[inline(always)]
fn mad<const FUSED: bool>(x: f32, y: f32, z: f32) -> f32 {
    if FUSED { x.mul_add(y, z) } else { x * y + z }
}

/// e^x on ±87. Split ln 2 so the reduction also works without an FMA.
/// Relative error below 5e-7 (see the sweep in the tests).
#[inline(always)]
fn exp<const FUSED: bool>(x: f32) -> f32 {
    const ROUND: f32 = 12_582_912.;
    let x = x.clamp(-87., 87.);
    let shifted = mad::<FUSED>(x, std::f32::consts::LOG2_E, ROUND);
    let n = shifted - ROUND;
    let r = mad::<FUSED>(n, -1.428_606_8e-6, mad::<FUSED>(n, -0.693_145_75, x));
    let p = mad::<FUSED>(r, 1.388_888_9e-3, 8.333_334e-3);
    let p = mad::<FUSED>(p, r, 4.166_666_8e-2);
    let p = mad::<FUSED>(p, r, 1.666_666_7e-1);
    let p = mad::<FUSED>(p, r, 0.5);
    let p = mad::<FUSED>(p, r, 1.);
    let p = mad::<FUSED>(p, r, 1.);
    p * f32::from_bits(shifted.to_bits().wrapping_add(127) << 23)
}
vector_loop!(gelu, gelu_loop(x: &mut [f32]));
/// x · Φ(x) via the erf approximation of Abramowitz and Stegun 7.1.26
/// (maximum absolute error of the approximation 1.5e-7).
#[inline(always)]
fn gelu_loop<const FUSED: bool>(x: &mut [f32]) {
    for v in x {
        let z = v.abs() * std::f32::consts::FRAC_1_SQRT_2;
        let t = 1. / mad::<FUSED>(z, 0.327_591_1, 1.);
        let p = mad::<FUSED>(t, 1.061_405_4, -1.453_152);
        let p = mad::<FUSED>(p, t, 1.421_413_7);
        let p = mad::<FUSED>(p, t, -0.284_496_74);
        let p = mad::<FUSED>(p, t, 0.254_829_6);
        let tail = t * p * exp::<FUSED>(-z * z);
        *v = 0.5 * (*v + v.abs() * (1. - tail));
    }
}
/// The sum of `f` over `x`, in lanes a vector wide.
#[inline(always)]
fn sum(x: &[f32], f: impl Fn(f32) -> f32) -> f32 {
    let mut lanes = [0f32; 16];
    let (whole, rest) = x.as_chunks::<16>();
    for part in whole {
        for (lane, v) in lanes.iter_mut().zip(part) {
            *lane += f(*v);
        }
    }
    lanes.iter().sum::<f32>() + rest.iter().map(|v| f(*v)).sum::<f32>()
}
#[inline(always)]
fn largest(x: &[f32]) -> f32 {
    let mut lanes = [f32::NEG_INFINITY; 16];
    let (whole, rest) = x.as_chunks::<16>();
    for part in whole {
        for (lane, v) in lanes.iter_mut().zip(part) {
            *lane = lane.max(*v);
        }
    }
    lanes.iter().chain(rest).copied().fold(f32::NEG_INFINITY, f32::max)
}
vector_loop!(softmax, softmax_loop(row: &mut [f32]));
#[inline(always)]
fn softmax_loop<const FUSED: bool>(row: &mut [f32]) {
    let max = largest(row);
    for s in row.iter_mut() {
        *s = exp::<FUSED>(*s - max);
    }
    let inv = 1. / sum(row, |v| v);
    for s in row.iter_mut() {
        *s *= inv;
    }
}
vector_loop!(layer_norm, layer_norm_loop(x: &mut [f32], width: usize, w: &[f32], b: &[f32]));
#[inline(always)]
fn layer_norm_loop<const FUSED: bool>(x: &mut [f32], width: usize, w: &[f32], b: &[f32]) {
    for row in x.chunks_exact_mut(width) {
        let mean = sum(row, |v| v) / width as f32;
        let var = sum(row, |v| (v - mean) * (v - mean)) / width as f32;
        let inv = 1. / (var + 1e-5).sqrt();
        for ((v, w), b) in row.iter_mut().zip(w).zip(b) {
            *v = (*v - mean) * inv * w + b;
        }
    }
}
// Each of the 512 channels over time (a group per channel).
vector_loop!(group_norm, group_norm_loop(y: &mut [f32], w: &[f32], b: &[f32]));
#[inline(always)]
fn group_norm_loop<const FUSED: bool>(y: &mut [f32], w: &[f32], b: &[f32]) {
    let over = (y.len() / 512) as f32;
    let (mut mean, mut scale) = (vec![0f32; 512], vec![0f32; 512]);
    for row in y.chunks_exact(512) {
        for (m, v) in mean.iter_mut().zip(row) {
            *m += v / over;
        }
    }
    for row in y.chunks_exact(512) {
        for ((s, v), m) in scale.iter_mut().zip(row).zip(&mean) {
            *s += (v - m) * (v - m) / over;
        }
    }
    for (s, w) in scale.iter_mut().zip(w) {
        *s = w / (*s + 1e-5).sqrt();
    }
    for row in y.chunks_exact_mut(512) {
        for (((v, m), s), b) in row.iter_mut().zip(&mean).zip(&scale).zip(b) {
            *v = (*v - m) * s + b;
        }
    }
}
fn add_bias(x: &mut [f32], b: &[f32]) {
    for row in x.chunks_exact_mut(b.len()) {
        for (v, b) in row.iter_mut().zip(b) {
            *v += b;
        }
    }
}

struct Layer {
    q: (Vec<f32>, Vec<f32>),
    k: (Vec<f32>, Vec<f32>),
    v: (Vec<f32>, Vec<f32>),
    out: (Vec<f32>, Vec<f32>),
    norm: (Vec<f32>, Vec<f32>),
    up: (Vec<f32>, Vec<f32>),
    down: (Vec<f32>, Vec<f32>),
    final_norm: (Vec<f32>, Vec<f32>),
}
/// The loaded model (about 380 MB of weights).
pub struct Aligner {
    conv: Vec<Vec<f32>>,
    group_norm: (Vec<f32>, Vec<f32>),
    projection_norm: (Vec<f32>, Vec<f32>),
    projection: (Vec<f32>, Vec<f32>),
    /// Weight-normalised, `[16 × 128 × 48 × 48]`: group, tap, out, in.
    position: (Vec<f32>, Vec<f32>),
    encoder_norm: (Vec<f32>, Vec<f32>),
    layers: Vec<Layer>,
    head: (Vec<f32>, Vec<f32>),
}

/// A safetensors file's F32 tensors, read one at a time.
struct Tensors {
    file: File,
    data: u64,
    index: HashMap<String, (Vec<usize>, u64, u64)>,
}
impl Tensors {
    fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("The aligner can’t be read: {e}"))?;
        let mut len = [0u8; 8];
        file.read_exact(&mut len).map_err(|e| e.to_string())?;
        let len = u64::from_le_bytes(len);
        if len > 16 << 20 {
            return Err("The aligner file is damaged.".into());
        }
        let mut header = vec![0u8; len as usize];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        let header: serde_json::Value =
            serde_json::from_slice(&header).map_err(|_| "The aligner file is damaged.")?;
        let mut index = HashMap::new();
        for (name, t) in header.as_object().into_iter().flatten() {
            if name == "__metadata__" {
                continue;
            }
            if t["dtype"] != "F32" {
                return Err(format!("The aligner’s {name} isn’t F32."));
            }
            let shape = t["shape"]
                .as_array()
                .map(|s| s.iter().filter_map(|d| d.as_u64()).map(|d| d as usize).collect())
                .unwrap_or_default();
            let at = &t["data_offsets"];
            let (Some(a), Some(b)) = (at[0].as_u64(), at[1].as_u64()) else {
                return Err("The aligner file is damaged.".into());
            };
            index.insert(name.clone(), (shape, a, b));
        }
        Ok(Self { file, data: 8 + len, index })
    }
    fn get(&mut self, name: &str, shape: &[usize]) -> Result<Vec<f32>, String> {
        let (have, a, b) = self
            .index
            .get(name)
            .cloned()
            .ok_or_else(|| format!("The aligner lacks {name}."))?;
        if have != shape || b - a != 4 * shape.iter().product::<usize>() as u64 {
            return Err(format!("The aligner’s {name} has shape {have:?}, not {shape:?}."));
        }
        let mut bytes = vec![0u8; (b - a) as usize];
        self.file
            .seek(SeekFrom::Start(self.data + a))
            .and_then(|_| self.file.read_exact(&mut bytes))
            .map_err(|e| e.to_string())?;
        Ok(bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect())
    }
    fn pair(&mut self, name: &str, shape: &[usize]) -> Result<(Vec<f32>, Vec<f32>), String> {
        Ok((
            self.get(&format!("{name}.weight"), shape)?,
            self.get(&format!("{name}.bias"), &shape[..1])?,
        ))
    }
}

impl Aligner {
    /// Loads `model.safetensors` of `facebook/wav2vec2-base-960h`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut t = Tensors::open(path)?;
        let fe = "wav2vec2.feature_extractor.conv_layers";
        let mut conv = vec![];
        for (i, (k, _)) in CONV.iter().enumerate() {
            let cin = if i == 0 { 1 } else { 512 };
            conv.push(as_read(&t.get(&format!("{fe}.{i}.conv.weight"), &[512, cin, *k])?, cin, *k));
        }
        let group_norm = t.pair(&format!("{fe}.0.layer_norm"), &[512])?;
        let projection_norm = t.pair("wav2vec2.feature_projection.layer_norm", &[512])?;
        let projection = t.pair("wav2vec2.feature_projection.projection", &[HIDDEN, 512])?;
        let g = t.get("wav2vec2.encoder.pos_conv_embed.conv.weight_g", &[1, 1, 128])?;
        let mut v = t.get("wav2vec2.encoder.pos_conv_embed.conv.weight_v", &[HIDDEN, 48, 128])?;
        // weight_norm over dim 2: each kernel tap scaled by g over its norm.
        for k in 0..128 {
            let norm = (0..HIDDEN * 48).map(|i| v[i * 128 + k].powi(2)).sum::<f32>().sqrt();
            for i in 0..HIDDEN * 48 {
                v[i * 128 + k] *= g[k] / norm.max(1e-12);
            }
        }
        // [group × tap × out × in], a tap's weights together.
        let mut taps = vec![0f32; v.len()];
        for (o, kernel) in v.chunks_exact(48 * 128).enumerate() {
            let (group, out) = (o / 48, o % 48);
            for (i, channel) in kernel.chunks_exact(128).enumerate() {
                for (tap, w) in channel.iter().enumerate() {
                    taps[((group * 128 + tap) * 48 + out) * 48 + i] = *w;
                }
            }
        }
        let position = (taps, t.get("wav2vec2.encoder.pos_conv_embed.conv.bias", &[HIDDEN])?);
        let encoder_norm = t.pair("wav2vec2.encoder.layer_norm", &[HIDDEN])?;
        let mut layers = vec![];
        for i in 0..LAYERS {
            let p = format!("wav2vec2.encoder.layers.{i}");
            layers.push(Layer {
                q: t.pair(&format!("{p}.attention.q_proj"), &[HIDDEN, HIDDEN])?,
                k: t.pair(&format!("{p}.attention.k_proj"), &[HIDDEN, HIDDEN])?,
                v: t.pair(&format!("{p}.attention.v_proj"), &[HIDDEN, HIDDEN])?,
                out: t.pair(&format!("{p}.attention.out_proj"), &[HIDDEN, HIDDEN])?,
                norm: t.pair(&format!("{p}.layer_norm"), &[HIDDEN])?,
                up: t.pair(&format!("{p}.feed_forward.intermediate_dense"), &[3072, HIDDEN])?,
                down: t.pair(&format!("{p}.feed_forward.output_dense"), &[HIDDEN, 3072])?,
                final_norm: t.pair(&format!("{p}.final_layer_norm"), &[HIDDEN])?,
            });
        }
        let head = t.pair("lm_head", &[CLASSES, HIDDEN])?;
        Ok(Self { conv, group_norm, projection_norm, projection, position, encoder_norm, layers, head })
    }

    /// Emissions and energy of all of `samples` (16 kHz mono).
    pub fn emissions(&self, samples: &[f32]) -> Emissions {
        let mut stream = self.stream();
        stream.push(samples);
        stream.finish()
    }
    /// Reads audio as it arrives: the network runs on each 15 s as soon as
    /// the second after it is here, so a long file never sits in memory.
    pub fn stream(&self) -> Stream<'_> {
        static NEVER_CANCEL: AtomicBool = AtomicBool::new(false);
        self.stream_until(&NEVER_CANCEL)
    }

    pub(crate) fn stream_until<'a>(&'a self, cancel: &'a AtomicBool) -> Stream<'a> {
        Stream { aligner: self, cancel, samples: vec![], base: 0, received: 0, ready: 0, out: Emissions::default() }
    }

    /// One window through the network.
    fn forward(&self, samples: &[f32], cancel: &AtomicBool) -> Vec<f32> {
        if samples.len() < 400 {
            return vec![];
        }
        let n = samples.len() as f32;
        let mean = samples.iter().sum::<f32>() / n;
        let var = samples.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / n;
        let inv = 1. / (var + 1e-7).sqrt();
        let x: Vec<f32> = samples.iter().map(|s| (s - mean) * inv).collect();
        // Feature encoder, time-major [T × C].
        let mut h = x;
        let mut width = 1;
        for (i, &(k, stride)) in CONV.iter().enumerate() {
            let len = h.len() / width;
            if len < k {
                return vec![];
            }
            let frames = (len - k) / stride + 1;
            let mut y = vec![0f32; frames * 512];
            let cols = width * k;
            let block = (1 << 22) / cols.max(1);
            let mut col = vec![0f32; block.min(frames) * cols];
            for start in (0..frames).step_by(block) {
                if cancel.load(Ordering::Relaxed) {
                    return vec![];
                }
                let rows = block.min(frames - start);
                for (r, window) in col.chunks_exact_mut(cols).take(rows).enumerate() {
                    let from = (start + r) * stride * width;
                    window.copy_from_slice(&h[from..from + cols]);
                }
                matmul_t(&col, &self.conv[i], rows, 512, cols, &mut y[start * 512..]);
            }
            if i == 0 {
                group_norm(&mut y, &self.group_norm.0, &self.group_norm.1);
            }
            blocks(&mut y, 512, 128, |_, rows| gelu(rows));
            h = y;
            width = 512;
        }
        let t = h.len() / 512;
        layer_norm(&mut h, 512, &self.projection_norm.0, &self.projection_norm.1);
        let mut x = vec![0f32; t * HIDDEN];
        matmul_t(&h, &self.projection.0, t, HIDDEN, 512, &mut x);
        add_bias(&mut x, &self.projection.1);
        drop(h);
        // Convolutional position embedding: 16 groups of 48, kernel 128,
        // padding 64; a tap at a time, straight from the padded frames.
        let mut pos = vec![0f32; t * HIDDEN];
        let mut padded = vec![0f32; (t + 128) * HIDDEN];
        padded[64 * HIDDEN..(t + 64) * HIDDEN].copy_from_slice(&x);
        blocks(&mut pos, HIDDEN, 16, |start, rows| {
            for (g, group) in self.position.0.chunks_exact(128 * 48 * 48).enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                for (tap, weight) in group.chunks_exact(48 * 48).enumerate() {
                    let input = &padded[(start + tap) * HIDDEN + g * 48..];
                    add_matmul_t(input, weight, rows.len() / HIDDEN, 48, HIDDEN, &mut rows[g * 48..]);
                }
            }
        });
        drop(padded);
        add_bias(&mut pos, &self.position.1);
        gelu(&mut pos);
        for (a, b) in x.iter_mut().zip(&pos) {
            *a += b;
        }
        drop(pos);
        layer_norm(&mut x, HIDDEN, &self.encoder_norm.0, &self.encoder_norm.1);
        let mut q = vec![0f32; t * HIDDEN];
        let mut k = vec![0f32; t * HIDDEN];
        let mut v = vec![0f32; t * HIDDEN];
        let mut ctx = vec![0f32; t * HIDDEN];
        // One scratch area for serial attention, one per independent head
        // when the work is split across the pool. Reuse it in every layer.
        let lanes = if cfg!(target_os = "linux") { HEADS } else { 1 };
        let mut scratch = vec![vec![0f32; t * (t + 4 * 64)]; lanes];
        let mut up = vec![0f32; t * 3072];
        let mut tmp = vec![0f32; t * HIDDEN];
        let scale = 1. / 8.; // head width 64
        for layer in &self.layers {
            if cancel.load(Ordering::Relaxed) {
                return vec![];
            }
            matmul_t(&x, &layer.q.0, t, HIDDEN, HIDDEN, &mut q);
            add_bias(&mut q, &layer.q.1);
            matmul_t(&x, &layer.k.0, t, HIDDEN, HIDDEN, &mut k);
            add_bias(&mut k, &layer.k.1);
            matmul_t(&x, &layer.v.0, t, HIDDEN, HIDDEN, &mut v);
            add_bias(&mut v, &layer.v.1);
            for first in (0..HEADS).step_by(lanes) {
                blocks(&mut scratch, 1, 1, |start, group| {
                    for (i, work) in group.iter_mut().enumerate() {
                        let hd = first + start + i;
                        let (head_o, work) = work.split_at_mut(t * 64);
                        let (head_q, work) = work.split_at_mut(t * 64);
                        let (head_k, work) = work.split_at_mut(t * 64);
                        let (head_v, scores) = work.split_at_mut(t * 64);
                        for r in 0..t {
                            let at = r * HIDDEN + hd * 64;
                            for c in 0..64 {
                                head_q[r * 64 + c] = q[at + c] * scale;
                            }
                            head_k[r * 64..(r + 1) * 64].copy_from_slice(&k[at..at + 64]);
                            head_v[r * 64..(r + 1) * 64].copy_from_slice(&v[at..at + 64]);
                        }
                        product(head_q, head_k, t, t, 64, scores);
                        scores.chunks_exact_mut(t).for_each(softmax);
                        matmul(scores, head_v, t, 64, t, head_o);
                    }
                });
                for (i, work) in scratch.iter().enumerate() {
                    for r in 0..t {
                        let at = r * HIDDEN + (first + i) * 64;
                        ctx[at..at + 64].copy_from_slice(&work[r * 64..(r + 1) * 64]);
                    }
                }
            }
            matmul_t(&ctx, &layer.out.0, t, HIDDEN, HIDDEN, &mut tmp);
            add_bias(&mut tmp, &layer.out.1);
            for (a, b) in x.iter_mut().zip(&tmp) {
                *a += b;
            }
            layer_norm(&mut x, HIDDEN, &layer.norm.0, &layer.norm.1);
            matmul_t(&x, &layer.up.0, t, 3072, HIDDEN, &mut up);
            blocks(&mut up, 3072, 16, |_, rows| {
                add_bias(rows, &layer.up.1);
                gelu(rows);
            });
            matmul_t(&up, &layer.down.0, t, HIDDEN, 3072, &mut tmp);
            add_bias(&mut tmp, &layer.down.1);
            for (a, b) in x.iter_mut().zip(&tmp) {
                *a += b;
            }
            layer_norm(&mut x, HIDDEN, &layer.final_norm.0, &layer.final_norm.1);
        }
        let mut logits = vec![0f32; t * CLASSES];
        matmul_t(&x, &self.head.0, t, CLASSES, HIDDEN, &mut logits);
        add_bias(&mut logits, &self.head.1);
        for row in logits.chunks_exact_mut(CLASSES) {
            let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let lse = max + row.iter().map(|v| (v - max).exp()).sum::<f32>().ln();
            for v in row.iter_mut() {
                *v -= lse;
            }
        }
        logits
    }

}

/// What the aligner heard: log-probabilities `[frames × 32]` (frame `f` is
/// the 20 ms from `f × 320` samples) and 10 ms energy in dB (frame `i`
/// centred on `i × 10 ms`).
#[derive(Clone, Debug, Default)]
pub struct Emissions {
    pub probs: Vec<f32>,
    pub db: Vec<f32>,
}
impl Emissions {
    pub fn frames(&self) -> usize {
        self.probs.len() / CLASSES
    }
}
/// [`Aligner::stream`]: push audio in order, then finish.
pub struct Stream<'a> {
    aligner: &'a Aligner,
    cancel: &'a AtomicBool,
    /// Audio from sample `base` on.
    samples: Vec<f32>,
    base: usize,
    received: usize,
    /// Cores whose audio is here, waiting to run together.
    ready: usize,
    out: Emissions,
}
/// Cores run at once: the network is on the CPU while the speech model is
/// on the GPU, and one core at a time left most of the CPU idle.
// Linux already divides each window over the pool. Start as soon as
// its context arrives instead of holding a minute of decoded audio.
const CORES_AT_ONCE: usize = if cfg!(target_os = "linux") { 1 } else { 4 };
impl Stream<'_> {
    fn core() -> usize {
        (WINDOW_SECONDS * 16_000.) as usize / HOP * HOP
    }
    fn context() -> usize {
        (CONTEXT_SECONDS * 16_000.) as usize / HOP * HOP
    }
    pub fn push(&mut self, more: &[f32]) {
        self.samples.extend_from_slice(more);
        self.received += more.len();
        while self.received >= self.next_core() + (self.ready + 1) * Self::core() + Self::context() {
            self.ready += 1;
            if self.ready == CORES_AT_ONCE {
                self.run_cores(&[false; CORES_AT_ONCE]);
            }
        }
        self.energy(false);
    }
    /// Absolute sample where the next core starts.
    fn next_core(&self) -> usize {
        self.out.frames() * HOP
    }
    /// The next cores, one per flag (`true`: the audio's last), through the
    /// network together, then their frames in order.
    fn run_cores(&mut self, last: &[bool]) {
        let start = self.next_core();
        let spans: Vec<(usize, usize, usize)> = (0..last.len())
            .map(|i| {
                let at = start + i * Self::core();
                let from = at.saturating_sub(Self::context());
                (at, from, (at + Self::core() + Self::context()).min(self.received))
            })
            .collect();
        let (aligner, samples, base, cancel) = (self.aligner, &self.samples, self.base, self.cancel);
        let here = &crate::priority::here();
        let rows: Vec<Vec<f32>> = std::thread::scope(|s| {
            let runs: Vec<_> = spans
                .iter()
                .map(|&(_, from, to)| {
                    s.spawn(move || {
                        let _in = here.enter();
                        aligner.forward(&samples[from - base..to - base], cancel)
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap_or_default()).collect()
        });
        for ((&(at, from, _), rows), &last) in spans.iter().zip(rows).zip(last) {
            let first = from / HOP;
            let end = if last { frames_for(self.received) } else { (at + Self::core()) / HOP };
            for f in at / HOP..end.max(at / HOP) {
                let local = f - first;
                let row = if local < rows.len() / CLASSES {
                    rows[local * CLASSES..(local + 1) * CLASSES].to_vec()
                } else if f > 0 {
                    self.out.probs[(f - 1) * CLASSES..f * CLASSES].to_vec()
                } else {
                    let mut blank = vec![-20f32; CLASSES];
                    blank[BLANK] = 0.;
                    blank
                };
                self.out.probs.extend(row);
            }
        }
        self.ready = 0;
        self.trim();
    }
    /// 10 ms energy for every frame whose 25 ms window has arrived.
    fn energy(&mut self, last: bool) {
        loop {
            let i = self.out.db.len();
            let (c, ) = (i * 160,);
            if !last && c + 200 > self.received {
                break;
            }
            if last && c > self.received {
                break;
            }
            let a = c.saturating_sub(200).max(self.base);
            let b = (c + 200).min(self.received);
            let e = self.samples[a - self.base..b.max(a) - self.base].iter().map(|s| s * s).sum::<f32>() / 400.;
            self.out.db.push(10. * (e + 1e-10).log10());
        }
        self.trim();
    }
    /// Drops audio both the network and the energy are done with.
    fn trim(&mut self) {
        let keep = self
            .next_core()
            .saturating_sub(Self::context())
            .min((self.out.db.len() * 160).saturating_sub(200));
        if keep > self.base + (1 << 20) {
            self.samples.drain(..keep - self.base);
            self.base = keep;
        }
    }
    pub fn finish(mut self) -> Emissions {
        // The cores left, as one at a time would run them: up to the one
        // that reaches the end.
        let mut last: Vec<bool> = vec![];
        let mut at = self.next_core();
        while at / HOP < frames_for(self.received) && last.last() != Some(&true) {
            last.push(at + Self::core() >= self.received);
            at += Self::core();
        }
        for batch in last.chunks(CORES_AT_ONCE) {
            self.run_cores(batch);
        }
        self.energy(true);
        self.out
    }
}
/// Words this far apart (by the speech model's own times) are fitted apart.
const BLOCK_PAUSE: f64 = 0.3;
/// Room each block gets past its words' own times, seconds.
const BLOCK_MARGIN: f64 = 0.6;
/// Re-times `words` (seconds from the first sample) on `emissions`: in
/// blocks cut where the speech model heard a pause, each fitted to its own
/// frames (plus a margin, never into the next block's).
pub fn refine(emissions: &Emissions, words: &mut [Word]) {
    let total = emissions.frames() as f64 * FRAME_SECONDS;
    let mut from = 0;
    while from < words.len() {
        let mut to = from + 1;
        while to < words.len() && words[to].start - words[to - 1].end < BLOCK_PAUSE && to - from < 400 {
            to += 1;
        }
        let before = if from > 0 { (words[from - 1].end + words[from].start) / 2. } else { 0. };
        let after = if to < words.len() { (words[to - 1].end + words[to].start) / 2. } else { total };
        let a = (words[from].start - BLOCK_MARGIN).max(before).max(0.);
        let b = (words[to - 1].end + BLOCK_MARGIN).min(after).min(total);
        let (fa, fb) = ((a / FRAME_SECONDS) as usize, ((b / FRAME_SECONDS).ceil() as usize).min(emissions.frames()));
        if fb > fa {
            fit(&emissions.probs[fa * CLASSES..fb * CLASSES], &emissions.db, fa, &mut words[from..to]);
        }
        from = to;
    }
}

/// Frames the model emits for `samples`.
pub fn frames_for(samples: usize) -> usize {
    let mut len = samples;
    for (k, s) in CONV {
        if len < k {
            return 0;
        }
        len = (len - k) / s + 1;
    }
    len
}
/// A word's letters as model classes (A–Z and the apostrophe), as the word
/// is spoken: a written token ("150,000", "6", "50%") is read out first
/// ([`crate::spoken`]), so it has letters to fit like any other word.
pub fn spell(word: &str) -> Vec<usize> {
    crate::spoken::spoken(word)
        .concat()
        .to_uppercase()
        .chars()
        .filter_map(|c| LETTERS.find(c).map(|i| 5 + i))
        .collect()
}
/// The CTC Viterbi path: each label's first and last frame, or `None` when
/// the frames can't hold the labels.
pub fn viterbi(emissions: &[f32], labels: &[usize]) -> Option<Vec<(usize, usize)>> {
    let frames = emissions.len() / CLASSES;
    let states = 2 * labels.len() + 1;
    let repeats = labels.windows(2).filter(|w| w[0] == w[1]).count();
    if labels.is_empty() || frames < labels.len() + repeats {
        return None;
    }
    let label = |s: usize| if s % 2 == 0 { BLANK } else { labels[s / 2] };
    let mut score = vec![f32::NEG_INFINITY; states];
    let mut next = vec![f32::NEG_INFINITY; states];
    let mut back = vec![0u8; frames * states];
    score[0] = emissions[label(0)];
    score[1] = emissions[label(1)];
    for f in 1..frames {
        let row = &emissions[f * CLASSES..(f + 1) * CLASSES];
        // States the start can reach by now.
        let reach = (2 * f + 2).min(states);
        for s in 0..states {
            next[s] = f32::NEG_INFINITY;
            if s >= reach {
                continue;
            }
            let mut best = score[s];
            let mut from = 0u8;
            if s >= 1 && score[s - 1] > best {
                best = score[s - 1];
                from = 1;
            }
            if s >= 2 && s % 2 == 1 && labels[s / 2] != labels[s / 2 - 1] && score[s - 2] > best {
                best = score[s - 2];
                from = 2;
            }
            next[s] = best + row[label(s)];
            back[f * states + s] = from;
        }
        std::mem::swap(&mut score, &mut next);
    }
    let mut s = if score[states - 1] >= score[states - 2] { states - 1 } else { states - 2 };
    if !score[s].is_finite() {
        return None;
    }
    // Walking back, a label's first visit is its last frame.
    let mut spans: Vec<Option<(usize, usize)>> = vec![None; labels.len()];
    for f in (0..frames).rev() {
        if s % 2 == 1 {
            let span = &mut spans[s / 2];
            *span = Some((f, span.map_or(f, |(_, last)| last)));
        }
        if f > 0 {
            s -= back[f * states + s] as usize;
        }
    }
    spans.into_iter().collect()
}
/// How one word sounds where the aligner forces it: its time (seconds from
/// frame 0) and the mean log-probability of its letters along the path, of
/// all of them, its first two and its last two (one each in a word of
/// three letters or fewer). A letter the sound lacks
/// (a word clipped at the cut) is forced onto a frame that says something
/// else and scores far below a spoken one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LetterFit {
    pub start: f64,
    pub end: f64,
    pub score: f32,
    pub head: f32,
    pub tail: f32,
}
/// Forces `words`, in order, onto all of `emissions` and scores each word's
/// letters ([`LetterFit`]); `None` for a word with no letters, and all
/// `None` when the frames can't hold them.
pub fn letter_fits(emissions: &Emissions, words: &[&str]) -> Vec<Option<LetterFit>> {
    let spelled: Vec<Vec<usize>> = words.iter().map(|w| spell(w)).collect();
    let labels: Vec<usize> = spelled.iter().flatten().copied().collect();
    let Some(spans) = viterbi(&emissions.probs, &labels) else {
        return vec![None; words.len()];
    };
    let letter = |k: usize, (a, b): (usize, usize)| -> f32 {
        let n = (b + 1 - a) as f32;
        (a..=b).map(|f| emissions.probs[f * CLASSES + labels[k]]).sum::<f32>() / n
    };
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let mut at = 0;
    spelled
        .iter()
        .map(|letters| {
            let range = at..at + letters.len();
            at += letters.len();
            if range.is_empty() {
                return None;
            }
            let scores: Vec<f32> = range.clone().map(|k| letter(k, spans[k])).collect();
            let n = (scores.len() / 2).clamp(1, 2);
            Some(LetterFit {
                start: spans[range.start].0 as f64 * FRAME_SECONDS,
                end: (spans[range.end - 1].1 + 1) as f64 * FRAME_SECONDS,
                score: mean(&scores),
                head: mean(&scores[..n]),
                tail: mean(&scores[scores.len() - n..]),
            })
        })
        .collect()
}
/// What the aligner's own model hears, with no words given: the most
/// likely class each frame, repeats merged, blanks dropped, split into
/// words at the word delimiter (seconds from frame 0). A second ear beside
/// the speech model, on the same emissions the letter fits use (w231).
pub fn greedy(emissions: &Emissions) -> Vec<Word> {
    const DELIMITER: usize = 4;
    let mut out: Vec<Word> = vec![];
    let mut text = String::new();
    let (mut start, mut end) = (0usize, 0usize);
    let mut last = BLANK;
    let close = |text: &mut String, start: usize, end: usize, out: &mut Vec<Word>| {
        if !text.is_empty() {
            out.push(Word { text: std::mem::take(text).to_lowercase(), start: start as f64 * FRAME_SECONDS, end: (end + 1) as f64 * FRAME_SECONDS, confidence: None });
        }
    };
    for f in 0..emissions.frames() {
        let row = &emissions.probs[f * CLASSES..(f + 1) * CLASSES];
        let best = (0..CLASSES).max_by(|&a, &b| row[a].total_cmp(&row[b])).unwrap_or(BLANK);
        if best != last {
            if best == DELIMITER {
                close(&mut text, start, end, &mut out);
            } else if best >= 5 {
                if text.is_empty() {
                    start = f;
                }
                text.push(LETTERS.as_bytes()[best - 5] as char);
                end = f;
            }
        } else if best >= 5 {
            end = f;
        }
        last = best;
    }
    close(&mut text, start, end, &mut out);
    out
}
/// Contractions a speech model writes without their "n't" when the t is
/// soft (w242: "money can't." came out "money can."): the word heard and
/// what may have been said.
const DROPPED_NOT: &[(&str, &str)] = &[
    ("can", "can't"), ("do", "don't"), ("does", "doesn't"), ("did", "didn't"), ("is", "isn't"),
    ("are", "aren't"), ("was", "wasn't"), ("were", "weren't"), ("could", "couldn't"),
    ("would", "wouldn't"), ("should", "shouldn't"), ("have", "haven't"), ("has", "hasn't"),
    ("had", "hadn't"), ("will", "won't"), ("ain", "ain't"),
];
/// A contraction's last letters heard at least this well (mean log-probability).
const NOT_HEARD: f32 = -2.0;
/// The second decode's words must fit the sound this much better than the
/// word the speech model wrote (mean log-probability per letter).
const REHEARD_BETTER: f32 = 1.0;
/// What the short-word recovery pass heard instead of a word.
#[derive(Clone, Debug, PartialEq)]
pub struct Reheard {
    pub words: Vec<Word>,
    pub why: &'static str,
}
/// Whether a word looks misheard: a run of three or more capitals that is
/// no acronym the speech model knows how to say (w242: "I interview" came
/// out "INEV"), or one the model was unsure of.
pub fn looks_misheard(word: &Word) -> bool {
    let core: String = word.text.trim().chars().filter(|c| c.is_alphabetic()).collect();
    let caps = core.chars().count() >= 3 && core.chars().all(|c| c.is_uppercase());
    caps || word.confidence.is_some_and(|c| c < 0.4)
}
/// Whether the recovery pass reads a word again: one that looks misheard,
/// or a word whose "n't" a speech model drops, before quiet or at a
/// sentence's end (where a soft t goes unwritten).
pub fn worth_rehearing(word: &Word, quiet_after: f64) -> bool {
    let text = word.text.trim();
    let core: String = text.chars().take_while(|c| c.is_alphanumeric() || *c == '\'').collect::<String>().to_lowercase();
    looks_misheard(word)
        || (DROPPED_NOT.iter().any(|(w, _)| *w == core) && (quiet_after >= 0.08 || text.ends_with(['.', '!', '?', ','])))
}
/// The short-word recovery pass, on the aligner's own emissions `em` over
/// `said`'s sound and the quiet after it (`said`'s times in seconds from
/// frame 0): a contraction whose "n't" is in the sound, or, for a word that
/// looks misheard, what the aligner's free decode hears there when it fits
/// the sound clearly better. `None` keeps the word.
pub fn rehear(em: &Emissions, said: &Word) -> Option<Reheard> {
    let text = said.text.trim();
    let core: String = text.chars().take_while(|c| c.is_alphanumeric() || *c == '\'').collect();
    let tail = &text[core.len()..];
    let lower = core.to_lowercase();
    if let Some((_, contraction)) = DROPPED_NOT.iter().find(|(w, _)| *w == lower) {
        // The apostrophe is often not voiced in the model's letters: the
        // better of the two spellings.
        let bare = contraction.replace('\'', "");
        let full = [letter_fits(em, &[contraction])[0], letter_fits(em, &[&bare])[0]]
            .into_iter()
            .flatten()
            .max_by(|a, b| a.tail.total_cmp(&b.tail));
        if let (Some(base), Some(full)) = (letter_fits(em, &[&lower])[0], full)
            && full.tail > NOT_HEARD
            && full.score > base.score - 0.25
        {
            let mut cased: String = contraction.to_string();
            if core.chars().next().is_some_and(char::is_uppercase) {
                cased = cased[..1].to_uppercase() + &cased[1..];
            }
            return Some(Reheard {
                words: vec![Word { text: format!("{cased}{tail}"), start: said.start, end: said.end.max(full.end), confidence: None }],
                why: "its \"n't\" is in the sound",
            });
        }
        return None;
    }
    if !looks_misheard(said) {
        return None;
    }
    let heard: Vec<Word> = greedy(em)
        .into_iter()
        .filter(|w| w.end > said.start - 0.05 && w.start < said.end + 0.05)
        .collect();
    let plausible = |w: &Word| w.text == "i" || w.text == "a" || (w.text.chars().count() >= 2 && w.text.chars().any(|c| "aeiouy".contains(c)));
    if heard.is_empty() || !heard.iter().all(plausible) {
        return None;
    }
    let joined: String = heard.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    if joined == lower || joined.replace(' ', "").len() < lower.len() {
        return None;
    }
    let texts: Vec<&str> = heard.iter().map(|w| w.text.as_str()).collect();
    let theirs = letter_fits(em, &texts);
    let ours = letter_fits(em, &[&lower])[0]?;
    if theirs.iter().any(Option::is_none) {
        return None;
    }
    let mean = theirs.iter().flatten().map(|f| f.score).sum::<f32>() / theirs.len() as f32;
    if mean < ours.score + REHEARD_BETTER {
        return None;
    }
    let last = heard.len() - 1;
    Some(Reheard {
        words: heard
            .iter()
            .enumerate()
            .map(|(k, w)| Word {
                text: format!("{}{}", if w.text == "i" { "I".to_string() } else { w.text.clone() }, if k == last { tail } else { "" }),
                start: w.start,
                end: w.end,
                confidence: None,
            })
            .collect(),
        why: "the aligner's own decode hears these words there, and they fit the sound far better",
    })
}
/// 10 ms energy in dB, frame `i` centred on `i × 10 ms` (as [`Stream`] keeps it).
#[cfg(test)]
fn energy_db(samples: &[f32]) -> Vec<f32> {
    let n = samples.len().div_ceil(160) + 1;
    (0..n)
        .map(|i| {
            let c = i as isize * 160;
            let (a, b) = ((c - 200).max(0) as usize, ((c + 200).max(0) as usize).min(samples.len()));
            let e = samples[a.min(b)..b].iter().map(|s| s * s).sum::<f32>() / 400.;
            10. * (e + 1e-10).log10()
        })
        .collect()
}
/// Fits `words` to `probs` (frames from `first` on) and the whole energy
/// `db`; times come out in seconds from frame 0.
fn fit(probs: &[f32], db: &[f32], first: usize, words: &mut [Word]) {
    let emissions = probs;
    let spelled: Vec<Vec<usize>> = words.iter().map(|w| spell(&w.text)).collect();
    let labels: Vec<usize> = spelled.iter().flatten().copied().collect();
    let Some(spans) = viterbi(emissions, &labels) else {
        return;
    };
    let gap = (MAX_LETTER_GAP / FRAME_SECONDS) as usize;
    let mut at = 0;
    let mut timed: Vec<Option<(f64, f64)>> = vec![];
    for letters in &spelled {
        let mut s = &spans[at..at + letters.len()];
        at += letters.len();
        while s.len() > 1 && s[1].0.saturating_sub(s[0].1) > gap {
            s = &s[1..];
        }
        while s.len() > 1 && s[s.len() - 1].0.saturating_sub(s[s.len() - 2].1) > gap {
            s = &s[..s.len() - 1];
        }
        timed.push(s.first().map(|head| {
            (
                (first + head.0) as f64 * FRAME_SECONDS,
                (first + s[s.len() - 1].1 + 1) as f64 * FRAME_SECONDS,
            )
        }));
    }
    // A word after a pause starts where the sound rises 12 dB over the pause.
    let mut previous_end = first as f64 * FRAME_SECONDS;
    for t in timed.iter_mut().flatten() {
        if !db.is_empty() && t.0 - previous_end >= SNAP_PAUSE {
            let a = ((t.0 - 0.12).max(0.) * 100.) as usize;
            let b = (((t.0 + 0.06) * 100.) as usize).min(db.len());
            let before = &db[a.saturating_sub(20)..=a.min(db.len() - 1)];
            let mut sorted = before.to_vec();
            sorted.sort_by(f32::total_cmp);
            let floor = sorted[sorted.len() / 5];
            if let Some(f) = (a..b).find(|&f| db[f] > floor + 12.) {
                t.0 = (f as f64 / 100.).min(t.1 - 0.02).max(previous_end);
            }
        }
        previous_end = t.1;
    }
    let round = |v: f64| (v * 1000.).round() / 1000.;
    for i in 0..words.len() {
        if let Some((s, e)) = timed[i] {
            words[i].start = round(s);
            words[i].end = round(e);
        }
    }
    // Words with nothing to say (a dash) sit between their timed neighbours;
    // a word in a script the aligner can't spell (你好, مرحبا) keeps the
    // speech model's own times, inside its neighbours.
    for i in 0..words.len() {
        if timed[i].is_none() {
            let before = (0..i)
                .rev()
                .find_map(|j| timed[j].map(|t| t.1))
                .unwrap_or(first as f64 * FRAME_SECONDS);
            let after = (i + 1..words.len()).find_map(|j| timed[j].map(|t| t.0)).unwrap_or(f64::INFINITY);
            if words[i].text.chars().any(char::is_alphanumeric) {
                let inside = |v: f64| v.max(before).min(after.max(before));
                (words[i].start, words[i].end) = (round(inside(words[i].start)), round(inside(words[i].end)));
            } else {
                let after = if after.is_finite() { after } else { before };
                words[i].start = round(before.min(after));
                words[i].end = round(after.max(before));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_ways_of_multiplying_give_the_plain_sum() {
        let (m, n, k) = (3, 4, 5);
        let a: Vec<f32> = (0..m * k).map(|i| i as f32 - 6.).collect();
        let b: Vec<f32> = (0..k * n).map(|i| (i * i % 7) as f32 - 2.).collect();
        let turned: Vec<f32> = (0..n * k).map(|i| b[i % k * n + i / k]).collect();
        let sum = |i: usize| (0..k).map(|p| a[i / n * k + p] * b[p * n + i % n]).sum();
        let plain: Vec<f32> = (0..m * n).map(sum).collect();
        let mut c = vec![9.; m * n];
        matmul(&a, &b, m, n, k, &mut c);
        assert_eq!(c, plain);
        c.fill(9.);
        matmul_t(&a, &turned, m, n, k, &mut c);
        assert_eq!(c, plain);
        // Added to what is there, rows of a wider table, a square weight.
        let (a, b) = (&a[..14], &b[..16]);
        let sum = |i: usize| 1. + (0..4).map(|p| a[i / 4 * 5 + p] * b[i % 4 * 4 + p]).sum::<f32>();
        let mut c = vec![1.; 14];
        add_matmul_t(a, b, 3, 4, 5, &mut c);
        for i in 0..12 {
            assert_eq!(c[i / 4 * 5 + i % 4], sum(i));
        }
        assert_eq!((c[4], c[9]), (1., 1.));
    }
    #[test]
    fn vector_loops_agree_with_portable_math_including_a_short_tail() {
        let data: Vec<_> = (-4097..4098).map(|i| i as f32 / 512.).collect();
        for (fast, plain) in [
            (gelu as fn(&mut [f32]), gelu_loop::<false> as fn(&mut [f32])),
            (softmax, softmax_loop::<false>),
        ] {
            let (mut a, mut b) = (data.clone(), data.clone());
            fast(&mut a);
            plain(&mut b);
            assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() <= 1e-6));
        }
    }
    fn word(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    /// The network's own arithmetic against the exact values.
    #[test]
    fn the_fast_functions_stay_on_the_exact_ones() {
        for i in -8700..=880 {
            let x = i as f32 / 100.;
            let exact = f64::from(x).exp();
            for approx in [exp::<false>(x), exp::<true>(x)] {
                assert!((f64::from(approx) / exact - 1.).abs() < 5e-7, "e^{x}");
            }
        }
        // x · Φ(x) at whole numbers, from a table of the normal curve.
        let area = [0.5, 0.841_344_746, 0.977_249_868, 0.998_650_102, 0.999_968_329];
        for (i, area) in area.iter().enumerate() {
            let x = i as f32;
            let mut both = [x, -x];
            gelu(&mut both);
            let exact = [x * *area as f32, -x * (1. - *area) as f32];
            assert!(both.iter().zip(exact).all(|(a, b)| (a - b).abs() < 1e-6), "{both:?} {exact:?}");
        }
        let mut row: Vec<f32> = (0..37).map(|i| (i as f32 * 0.7).sin() * 9.).collect();
        softmax(&mut row);
        assert!((row.iter().sum::<f32>() - 1.).abs() < 1e-6);
        let mut row: Vec<f32> = (0..37).map(|i| i as f32).collect();
        layer_norm(&mut row, 37, &[1.; 37], &[0.; 37]);
        assert!(row.iter().sum::<f32>().abs() < 1e-4 && (row.iter().map(|v| v * v).sum::<f32>() / 37. - 1.).abs() < 1e-4);
    }
    /// Emissions where `plan[f]` is the class frame `f` is sure of.
    fn sure(plan: &[usize]) -> Vec<f32> {
        let mut e = vec![-20f32; plan.len() * CLASSES];
        for (f, &c) in plan.iter().enumerate() {
            e[f * CLASSES + c] = 0.;
        }
        e
    }
    #[test]
    fn greedy_reads_words_off_the_emissions() {
        let (h, i) = (spell("H")[0], spell("I")[0]);
        let e = Emissions { probs: sure(&[0, h, h, 0, i, 4, 4, 0, i, 0, 0, h, 0, h, 4]), db: vec![] };
        let words = greedy(&e);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["hi", "ihh"]);
        assert!((words[0].start - 0.02).abs() < 1e-9 && (words[0].end - 0.1).abs() < 1e-9, "{words:?}");
    }
    /// Emissions spelling `text` (blank between letters, the delimiter
    /// between words), each letter `frames` frames, with `pad` blanks after.
    fn spoken(text: &str, frames: usize, pad: usize) -> Vec<usize> {
        let mut plan = vec![0];
        for (k, word) in text.split(' ').enumerate() {
            if k > 0 {
                plan.extend([4, 4]);
            }
            for c in spell(word) {
                plan.extend(std::iter::repeat_n(c, frames));
                plan.push(0);
            }
        }
        plan.extend(std::iter::repeat_n(0, pad));
        plan
    }
    /// w242: a contraction whose n't is in the sound comes back whole; one
    /// whose t isn't stays as heard.
    #[test]
    fn a_dropped_nt_in_the_sound_is_heard_again() {
        let e = Emissions { probs: sure(&spoken("cant", 3, 10)), db: vec![] };
        let said = Word { text: "can.".into(), start: 0.02, end: 0.3, confidence: None };
        let r = rehear(&e, &said).expect("can't");
        assert_eq!(r.words[0].text, "can't.");
        let e = Emissions { probs: sure(&spoken("can", 3, 10)), db: vec![] };
        assert_eq!(rehear(&e, &said), None);
    }
    /// w242: "I interview" written "INEV": the aligner's own decode hears
    /// the words, which fit the sound far better; a word that doesn't look
    /// misheard is left alone.
    #[test]
    fn a_misheard_run_of_capitals_is_read_again() {
        let e = Emissions { probs: sure(&spoken("i interview", 2, 6)), db: vec![] };
        let frames = e.frames() as f64 * FRAME_SECONDS;
        let said = Word { text: "INEV".into(), start: 0.0, end: frames, confidence: None };
        let r = rehear(&e, &said).expect("reheard");
        let texts: Vec<&str> = r.words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["I", "interview"]);
        let fine = Word { text: "Interview".into(), start: 0.0, end: frames, confidence: None };
        assert_eq!(rehear(&e, &fine), None);
    }
    #[test]
    fn spelling_keeps_letters_and_apostrophes() {
        assert_eq!(spell("It's"), vec![5 + 5, 5 + 1, 5 + 22, 5 + 7]);
        assert_eq!(spell("150"), spell("onehundredfifty"));
        assert_eq!(spell("6,"), spell("six"));
        assert!(spell("—").is_empty());
    }
    #[test]
    fn frames_follow_the_feature_encoder() {
        assert_eq!(frames_for(16_000), 49);
        assert_eq!(frames_for(400), 1);
        assert_eq!(frames_for(399), 0);
    }
    #[test]
    fn viterbi_finds_each_letter_and_repeated_letters_need_a_blank() {
        let (a, b) = (spell("A")[0], spell("B")[0]);
        let e = sure(&[0, a, a, 0, 0, b, 0, b, 0]);
        let spans = viterbi(&e, &[a, b, b]).unwrap();
        assert_eq!(spans, vec![(1, 2), (5, 5), (7, 7)]);
        // Two of the same letter can't share one frame run.
        assert!(viterbi(&sure(&[a, a]), &[a, a]).is_none());
    }
    #[test]
    fn words_take_their_letters_times_and_a_letter_lost_in_a_pause_is_dropped() {
        let h = spell("H")[0];
        let i = spell("I")[0];
        // "hi" twice; the second H is heard only in the pause, 1.2 s early.
        let mut plan = vec![0; 120];
        plan[10] = h;
        plan[12] = i;
        plan[40] = h;
        plan[102] = i;
        let e = sure(&plan);
        let samples = vec![0f32; 120 * HOP];
        let mut words = vec![word("hi", 0., 0.5), word("hi", 0.5, 1.)];
        fit(&e, &energy_db(&samples), 0, &mut words);
        assert_eq!((words[0].start, words[0].end), (0.2, 0.26));
        // The path takes the H at 0.8 s; the guard starts the word at its I.
        assert_eq!((words[1].start, words[1].end), (2.04, 2.06));
    }
    #[test]
    fn a_word_after_a_pause_starts_at_the_sound() {
        let (o, k) = (spell("O")[0], spell("K")[0]);
        let mut plan = vec![0; 100];
        plan[60] = o;
        plan[61] = k;
        let e = sure(&plan);
        // Silence, then a tone from 1.15 s: the letters say 1.2 s.
        let samples: Vec<f32> = (0..100 * HOP)
            .map(|n| if n >= 18_400 { (n as f32 * 0.1).sin() * 0.3 } else { 0. })
            .collect();
        let mut words = vec![word("ok", 0., 1.)];
        fit(&e, &energy_db(&samples), 0, &mut words);
        assert!((words[0].start - 1.15).abs() <= 0.011, "{:?}", words[0]);
        assert_eq!(words[0].end, 1.24);
    }
    #[test]
    fn blocks_cut_at_the_models_pauses_and_never_reach_into_each_other() {
        let (o, k) = (spell("O")[0], spell("K")[0]);
        // "ok" said at 1.0 s and at 1.6 s; the speech model put the second
        // 0.4 s early, but past a pause, so each is fitted on its own frames.
        let mut plan = vec![0; 150];
        (plan[50], plan[51], plan[80], plan[81]) = (o, k, o, k);
        let em = Emissions { probs: sure(&plan), db: vec![] };
        let mut words = vec![word("ok", 0.9, 1.0), word("ok", 1.3, 1.4)];
        refine(&em, &mut words);
        assert_eq!((words[0].start, words[0].end), (1.0, 1.04));
        assert_eq!((words[1].start, words[1].end), (1.6, 1.64));
    }
    #[test]
    fn unspellable_words_sit_between_neighbours_and_impossible_fits_change_nothing() {
        let a = spell("A")[0];
        let e = sure(&[0, a, 0, 0, 0, a, 0]);
        let samples = vec![0f32; 7 * HOP];
        let mut words = vec![word("a", 0., 0.1), word("—", 0.1, 0.2), word("a", 0.2, 0.3)];
        fit(&e, &energy_db(&samples), 0, &mut words);
        assert_eq!((words[1].start, words[1].end), (0.04, 0.1));
        // A word in another script keeps its own times, inside its neighbours.
        let mut mixed = vec![word("a", 0., 0.1), word("你好", 0.05, 0.09), word("a", 0.2, 0.3), word("世界", 0.13, 0.4)];
        fit(&e, &energy_db(&samples), 0, &mut mixed);
        assert_eq!((mixed[1].start, mixed[1].end), (0.05, 0.09));
        assert_eq!((mixed[3].start, mixed[3].end), (0.13, 0.4));
        let mut long = vec![word("abcdefgh", 0., 0.1)];
        fit(&e, &energy_db(&samples), 0, &mut long);
        assert_eq!((long[0].start, long[0].end), (0., 0.1));
    }
    #[test]
    fn a_letter_the_sound_lacks_scores_low_at_its_end_of_the_word() {
        let (o, k) = (spell("O")[0], spell("K")[0]);
        // "ok" said whole, then an "ok" whose K was cut off.
        let em = Emissions { probs: sure(&[0, o, k, 0, 0, o, 0]), db: vec![] };
        let fits = letter_fits(&em, &["ok", "ok"]);
        let (whole, cut) = (fits[0].unwrap(), fits[1].unwrap());
        assert_eq!((whole.start, whole.end), (0.02, 0.06));
        assert!(whole.tail > -0.01 && whole.head > -0.01, "{whole:?}");
        assert!(cut.head > -0.01 && cut.tail < -9., "{cut:?}");
        assert_eq!(letter_fits(&em, &["150"]), vec![None]);
    }
}
