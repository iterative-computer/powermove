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
        pub fn erff(x: f32) -> f32;
    }
}
/// `c[m×n] = a[m×k] · bᵀ` with `b` stored `[n×k]` (a PyTorch weight), row-major.
fn matmul_t(a: &[f32], b: &[f32], m: usize, n: usize, k: usize, c: &mut [f32]) {
    debug_assert!(a.len() >= m * k && b.len() >= n * k && c.len() >= m * n);
    if m == 0 {
        return;
    }
    // SAFETY: the slices hold the sizes asserted above; Accelerate reads a and
    // b and writes c within them.
    unsafe {
        blas::cblas_sgemm(
            101, 111, 112, m as i32, n as i32, k as i32, 1., a.as_ptr(), k as i32, b.as_ptr(),
            k as i32, 0., c.as_mut_ptr(), n as i32,
        );
    }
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
fn gelu(x: &mut [f32]) {
    for v in x {
        // SAFETY: a pure libm function.
        *v = 0.5 * *v * (1. + unsafe { blas::erff(*v * std::f32::consts::FRAC_1_SQRT_2) });
    }
}
fn layer_norm(x: &mut [f32], width: usize, w: &[f32], b: &[f32]) {
    for row in x.chunks_exact_mut(width) {
        let mean = row.iter().sum::<f32>() / width as f32;
        let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / width as f32;
        let inv = 1. / (var + 1e-5).sqrt();
        for (i, v) in row.iter_mut().enumerate() {
            *v = (*v - mean) * inv * w[i] + b[i];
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
    /// Weight-normalised, `[768 × 48 × 128]`.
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
            conv.push(t.get(&format!("{fe}.{i}.conv.weight"), &[512, cin, *k])?);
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
        let position = (v, t.get("wav2vec2.encoder.pos_conv_embed.conv.bias", &[HIDDEN])?);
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

    /// Log-probabilities `[frames × 32]` for 16 kHz mono `samples`, inferred
    /// in windows; frame `f` covers the 20 ms from `f × 320` samples.
    pub fn emissions(&self, samples: &[f32]) -> Vec<f32> {
        let total = frames_for(samples.len());
        let mut out = vec![0f32; total * CLASSES];
        let core = (WINDOW_SECONDS * 16_000.) as usize / HOP * HOP;
        let context = (CONTEXT_SECONDS * 16_000.) as usize / HOP * HOP;
        let mut at = 0;
        while at < samples.len() && at / HOP < total {
            let from = at.saturating_sub(context);
            let to = (at + core + context).min(samples.len());
            let rows = self.forward(&samples[from..to]);
            let first = from / HOP;
            let keep = (at / HOP)..((at + core) / HOP).min(total);
            for f in keep {
                let local = f - first;
                if local < rows.len() / CLASSES {
                    out[f * CLASSES..(f + 1) * CLASSES]
                        .copy_from_slice(&rows[local * CLASSES..(local + 1) * CLASSES]);
                } else if f > 0 {
                    let (done, rest) = out.split_at_mut(f * CLASSES);
                    rest[..CLASSES].copy_from_slice(&done[(f - 1) * CLASSES..]);
                }
            }
            at += core;
        }
        out
    }

    /// One window through the network.
    fn forward(&self, samples: &[f32]) -> Vec<f32> {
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
                let rows = block.min(frames - start);
                for r in 0..rows {
                    let t = (start + r) * stride;
                    let dst = &mut col[r * cols..(r + 1) * cols];
                    for ci in 0..width {
                        for kk in 0..k {
                            dst[ci * k + kk] = h[(t + kk) * width + ci];
                        }
                    }
                }
                matmul_t(&col, &self.conv[i], rows, 512, cols, &mut y[start * 512..]);
            }
            if i == 0 {
                // GroupNorm with a group per channel: each channel over time.
                let (w, b) = &self.group_norm;
                for c in 0..512 {
                    let mean = (0..frames).map(|t| y[t * 512 + c]).sum::<f32>() / frames as f32;
                    let var = (0..frames).map(|t| (y[t * 512 + c] - mean).powi(2)).sum::<f32>()
                        / frames as f32;
                    let inv = 1. / (var + 1e-5).sqrt();
                    for t in 0..frames {
                        let v = &mut y[t * 512 + c];
                        *v = (*v - mean) * inv * w[c] + b[c];
                    }
                }
            }
            gelu(&mut y);
            h = y;
            width = 512;
        }
        let t = h.len() / 512;
        layer_norm(&mut h, 512, &self.projection_norm.0, &self.projection_norm.1);
        let mut x = vec![0f32; t * HIDDEN];
        matmul_t(&h, &self.projection.0, t, HIDDEN, 512, &mut x);
        add_bias(&mut x, &self.projection.1);
        drop(h);
        // Convolutional position embedding: 16 groups of 48, kernel 128, padding 64.
        let mut pos = vec![0f32; t * HIDDEN];
        let cols = 48 * 128;
        let mut col = vec![0f32; t * cols];
        let mut part = vec![0f32; t * 48];
        for g in 0..16 {
            for r in 0..t {
                let dst = &mut col[r * cols..(r + 1) * cols];
                for ci in 0..48 {
                    for kk in 0..128 {
                        let src = r as isize + kk as isize - 64;
                        dst[ci * 128 + kk] = if src >= 0 && (src as usize) < t {
                            x[src as usize * HIDDEN + g * 48 + ci]
                        } else {
                            0.
                        };
                    }
                }
            }
            matmul_t(&col, &self.position.0[g * 48 * cols..(g + 1) * 48 * cols], t, 48, cols, &mut part);
            for r in 0..t {
                pos[r * HIDDEN + g * 48..r * HIDDEN + g * 48 + 48]
                    .copy_from_slice(&part[r * 48..(r + 1) * 48]);
            }
        }
        drop(col);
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
        let mut scores = vec![0f32; t * t];
        let mut head_q = vec![0f32; t * 64];
        let mut head_k = vec![0f32; t * 64];
        let mut head_v = vec![0f32; t * 64];
        let mut head_o = vec![0f32; t * 64];
        let mut up = vec![0f32; t * 3072];
        let mut tmp = vec![0f32; t * HIDDEN];
        let scale = 1. / 8.; // head width 64
        for layer in &self.layers {
            matmul_t(&x, &layer.q.0, t, HIDDEN, HIDDEN, &mut q);
            add_bias(&mut q, &layer.q.1);
            matmul_t(&x, &layer.k.0, t, HIDDEN, HIDDEN, &mut k);
            add_bias(&mut k, &layer.k.1);
            matmul_t(&x, &layer.v.0, t, HIDDEN, HIDDEN, &mut v);
            add_bias(&mut v, &layer.v.1);
            for hd in 0..HEADS {
                for r in 0..t {
                    let at = r * HIDDEN + hd * 64;
                    for c in 0..64 {
                        head_q[r * 64 + c] = q[at + c] * scale;
                    }
                    head_k[r * 64..(r + 1) * 64].copy_from_slice(&k[at..at + 64]);
                    head_v[r * 64..(r + 1) * 64].copy_from_slice(&v[at..at + 64]);
                }
                matmul_t(&head_q, &head_k, t, t, 64, &mut scores);
                for row in scores.chunks_exact_mut(t) {
                    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    let mut sum = 0.;
                    for s in row.iter_mut() {
                        *s = (*s - max).exp();
                        sum += *s;
                    }
                    for s in row.iter_mut() {
                        *s /= sum;
                    }
                }
                matmul(&scores, &head_v, t, 64, t, &mut head_o);
                for r in 0..t {
                    ctx[r * HIDDEN + hd * 64..r * HIDDEN + hd * 64 + 64]
                        .copy_from_slice(&head_o[r * 64..(r + 1) * 64]);
                }
            }
            matmul_t(&ctx, &layer.out.0, t, HIDDEN, HIDDEN, &mut tmp);
            add_bias(&mut tmp, &layer.out.1);
            for (a, b) in x.iter_mut().zip(&tmp) {
                *a += b;
            }
            layer_norm(&mut x, HIDDEN, &layer.norm.0, &layer.norm.1);
            matmul_t(&x, &layer.up.0, t, 3072, HIDDEN, &mut up);
            add_bias(&mut up, &layer.up.1);
            gelu(&mut up);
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

    /// Re-times `words` (seconds from the start of `samples`) on the sound.
    /// Words the model can't spell (numbers, other scripts) sit between their
    /// neighbours; when the letters can't fit the frames, nothing changes.
    pub fn refine(&self, samples: &[f32], words: &mut [Word]) {
        let emissions = self.emissions(samples);
        refine_with(&emissions, samples, words);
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
/// A word's letters as model classes (A–Z and the apostrophe).
pub fn spell(word: &str) -> Vec<usize> {
    word.to_uppercase()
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
/// 10 ms energy in dB, frame `i` centred on `i × 10 ms`.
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
/// Fits `words` to `emissions` of `samples` (both from the same start).
pub fn refine_with(emissions: &[f32], samples: &[f32], words: &mut [Word]) {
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
        timed.push(s.first().map(|first| {
            (first.0 as f64 * FRAME_SECONDS, (s[s.len() - 1].1 + 1) as f64 * FRAME_SECONDS)
        }));
    }
    // A word after a pause starts where the sound rises 12 dB over the pause.
    let db = energy_db(samples);
    let mut previous_end = 0.;
    for t in timed.iter_mut().flatten() {
        if t.0 - previous_end >= SNAP_PAUSE {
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
    // Unspellable words sit between their timed neighbours.
    for i in 0..words.len() {
        if timed[i].is_none() {
            let before = (0..i).rev().find_map(|j| timed[j].map(|t| t.1)).unwrap_or(0.);
            let after = (i + 1..words.len()).find_map(|j| timed[j].map(|t| t.0)).unwrap_or(before);
            words[i].start = round(before.min(after));
            words[i].end = round(after.max(before));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn word(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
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
    fn spelling_keeps_letters_and_apostrophes() {
        assert_eq!(spell("It's"), vec![5 + 5, 5 + 1, 5 + 22, 5 + 7]);
        assert!(spell("150").is_empty());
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
        refine_with(&e, &samples, &mut words);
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
        refine_with(&e, &samples, &mut words);
        assert!((words[0].start - 1.15).abs() <= 0.011, "{:?}", words[0]);
        assert_eq!(words[0].end, 1.24);
    }
    #[test]
    fn unspellable_words_sit_between_neighbours_and_impossible_fits_change_nothing() {
        let a = spell("A")[0];
        let e = sure(&[0, a, 0, 0, 0, a, 0]);
        let samples = vec![0f32; 7 * HOP];
        let mut words = vec![word("a", 0., 0.1), word("150", 0.1, 0.2), word("a", 0.2, 0.3)];
        refine_with(&e, &samples, &mut words);
        assert_eq!((words[1].start, words[1].end), (0.04, 0.1));
        let mut long = vec![word("abcdefgh", 0., 0.1)];
        refine_with(&e, &samples, &mut long);
        assert_eq!((long[0].start, long[0].end), (0., 0.1));
    }
}
