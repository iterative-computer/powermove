//! The aligner's network.
use super::{CLASSES, CONV, HEADS, HIDDEN, LAYERS, as_read};
use crate::{
    ggml::{EXACT, F32, Handle, Machine},
    tensors::Tensors,
};
use std::{
    path::Path,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};

type Pair = (Handle, Handle);

struct Layer {
    q: Pair,
    k: Pair,
    v: Pair,
    out: Pair,
    norm: Pair,
    up: Pair,
    down: Pair,
    final_norm: Pair,
}
struct Weights {
    conv: Vec<Handle>,
    group_norm: Pair,
    projection_norm: Pair,
    projection: Pair,
    position: Pair,
    encoder_norm: Pair,
    layers: Vec<Layer>,
    head: Pair,
}
struct Upload<'a> {
    machine: &'a Machine,
    data: Vec<(Handle, Vec<f32>)>,
}
impl Upload<'_> {
    fn tensor(&mut self, values: Vec<f32>, width: usize, groups: usize) -> Handle {
        let rows = values.len() / (width * groups);
        assert_eq!(values.len(), width * rows * groups);
        let t = self.machine.weight(F32, [width as i64, rows as i64, groups as i64, 1]);
        self.data.push((t, values));
        t
    }
    fn linear(&mut self, (w, b): (Vec<f32>, Vec<f32>)) -> Pair {
        let width = w.len() / b.len();
        let outputs = b.len();
        (self.tensor(w, width, 1), self.tensor(b, outputs, 1))
    }
    fn norm(&mut self, (w, b): (Vec<f32>, Vec<f32>)) -> Pair {
        let width = b.len();
        (self.tensor(w, width, 1), self.tensor(b, width, 1))
    }
    fn weights(&mut self, t: &mut Tensors) -> Result<Weights, String> {
        let fe = "wav2vec2.feature_extractor.conv_layers";
        let mut conv = vec![];
        for (i, (k, _)) in CONV.iter().enumerate() {
            let cin = if i == 0 { 1 } else { 512 };
            conv.push(self.tensor(
                as_read(
                    &t.get(&format!("{fe}.{i}.conv.weight"), &[512, cin, *k])?,
                    cin,
                    *k,
                ),
                cin * *k,
                1,
            ));
        }
        let group_norm = self.norm(t.pair(&format!("{fe}.0.layer_norm"), &[512])?);
        let projection_norm = self.norm(t.pair("wav2vec2.feature_projection.layer_norm", &[512])?);
        let projection =
            self.linear(t.pair("wav2vec2.feature_projection.projection", &[HIDDEN, 512])?);
        let g = t.get(
            "wav2vec2.encoder.pos_conv_embed.conv.weight_g",
            &[1, 1, 128],
        )?;
        let mut v = t.get(
            "wav2vec2.encoder.pos_conv_embed.conv.weight_v",
            &[HIDDEN, 48, 128],
        )?;
        // weight_norm over dim 2: each kernel tap scaled by g over its norm.
        for k in 0..128 {
            let norm = (0..HIDDEN * 48)
                .map(|i| v[i * 128 + k].powi(2))
                .sum::<f32>()
                .sqrt();
            for i in 0..HIDDEN * 48 {
                v[i * 128 + k] *= g[k] / norm.max(1e-12);
            }
        }
        // Per group, one matrix of 48 rows, each spanning 128 taps of 48 channels.
        let mut taps = vec![0f32; v.len()];
        for (o, kernel) in v.chunks_exact(48 * 128).enumerate() {
            let (group, out) = (o / 48, o % 48);
            for (i, channel) in kernel.chunks_exact(128).enumerate() {
                for (tap, w) in channel.iter().enumerate() {
                    taps[((group * 48 + out) * 128 + tap) * 48 + i] = *w;
                }
            }
        }
        let position = (
            self.tensor(taps, 48 * 128, 16),
            self.tensor(
                t.get("wav2vec2.encoder.pos_conv_embed.conv.bias", &[HIDDEN])?,
                HIDDEN,
                1,
            ),
        );
        let encoder_norm = self.norm(t.pair("wav2vec2.encoder.layer_norm", &[HIDDEN])?);
        let mut layers = vec![];
        for i in 0..LAYERS {
            let p = format!("wav2vec2.encoder.layers.{i}");
            layers.push(Layer {
                q: self.linear(t.pair(&format!("{p}.attention.q_proj"), &[HIDDEN, HIDDEN])?),
                k: self.linear(t.pair(&format!("{p}.attention.k_proj"), &[HIDDEN, HIDDEN])?),
                v: self.linear(t.pair(&format!("{p}.attention.v_proj"), &[HIDDEN, HIDDEN])?),
                out: self.linear(t.pair(&format!("{p}.attention.out_proj"), &[HIDDEN, HIDDEN])?),
                norm: self.norm(t.pair(&format!("{p}.layer_norm"), &[HIDDEN])?),
                up: self.linear(t.pair(
                    &format!("{p}.feed_forward.intermediate_dense"),
                    &[3072, HIDDEN],
                )?),
                down: self
                    .linear(t.pair(&format!("{p}.feed_forward.output_dense"), &[HIDDEN, 3072])?),
                final_norm: self.norm(t.pair(&format!("{p}.final_layer_norm"), &[HIDDEN])?),
            });
        }
        let head = self.linear(t.pair("lm_head", &[CLASSES, HIDDEN])?);
        Ok(Weights {
            conv,
            group_norm,
            projection_norm,
            projection,
            position,
            encoder_norm,
            layers,
            head,
        })
    }
}
const NODES: usize = 2048;
pub(super) struct Network {
    machine: Machine,
    weights: Weights,
    input: Handle,
    output: Handle,
    samples: usize,
    frames: usize,
}
// SAFETY: the handles are the machine's. Its owner holds a mutex
// throughout each use.
unsafe impl Send for Network {}
impl Network {
    pub(super) fn load(dir: &Path, file: &Path, cpu_only: bool) -> Result<Self, String> {
        let mut file = Tensors::open(file, "aligner")?;
        let mut machine = Machine::open(dir, crate::runtime::cpu_threads(), NODES, |_, _| !cpu_only)?;
        let mut upload = Upload { machine: &machine, data: Vec::new() };
        let weights = upload.weights(&mut file)?;
        let data = upload.data;
        machine.allocate()?;
        for (tensor, values) in data {
            if crate::lifetime::closing() {
                return Err("Speech is shutting down.".into());
            }
            machine.set(tensor, &values);
        }
        Ok(Self { machine, weights, input: null_mut(), output: null_mut(), samples: 0, frames: 0 })
    }
    pub(super) fn is_cpu(&self) -> bool {
        self.machine.is_cpu()
    }
    pub(super) fn name(&self) -> String {
        self.machine.name()
    }
    fn plan(&mut self, count: usize) -> Result<(), String> {
        let w = &self.weights;
        self.samples = 0;
        // SAFETY: the context lives through graph execution. Views below use
        // byte strides within contiguous time-major tensors, with the
        // number of frames reduced by each convolution's receptive field.
        self.machine.plan(4 * 1024 * 1024, |a, c| unsafe {
            let add = |x, b| (a.add)(c, x, b);
            let dot = |weight, x| {
                let y = (a.mul_mat)(c, weight, x);
                assert!((a.prec_set_acc)(y, EXACT));
                y
            };
            let linear = |x, (weight, bias): Pair| add(dot(weight, x), bias);
            let affine = |x, (weight, bias): Pair| add((a.mul)(c, x, weight), bias);
            let norm = |x, pair| affine((a.norm)(c, x, 1e-5), pair);
            let gelu = |x| (a.gelu_erf)(c, x);
            let cont = |x| (a.cont)(c, x);
            let transpose = |x| cont((a.transpose)(c, x));
            self.input = (a.new_tensor_3d)(c, 0, count as i64, 1, 1);
            (a.set_input)(self.input);
            let mut x = self.input;
            let mut width = 1;
            let mut frames = count;
            for (i, &(k, stride)) in CONV.iter().enumerate() {
                frames = (frames - k) / stride + 1;
                let windows = (a.view_2d)(
                    c,
                    x,
                    (k * width) as i64,
                    frames as i64,
                    stride * width * 4,
                    0,
                );
                x = dot(w.conv[i], cont(windows));
                if i == 0 {
                    let over_time = (a.norm)(c, transpose(x), 1e-5);
                    x = affine(transpose(over_time), w.group_norm);
                }
                x = gelu(x);
                width = 512;
            }
            let t = frames as i64;
            x = linear(norm(x, w.projection_norm), w.projection);
            // 16 channel groups, each with 48 outputs over 128 taps.
            let padded = (a.pad_ext)(c, x, 0, 0, 64, 63, 0, 0, 0, 0);
            let groups = (a.view_4d)(c, padded, 48, 128, t, 16, HIDDEN * 4, HIDDEN * 4, 48 * 4, 0);
            let cols = (a.cont_3d)(c, groups, 48 * 128, t, 16);
            let merge = |x| (a.cont_2d)(c, (a.permute)(c, x, 0, 2, 1, 3), HIDDEN as i64, t);
            let pos = merge(dot(w.position.0, cols));
            x = norm(add(x, gelu(add(pos, w.position.1))), w.encoder_norm);
            let heads = |x| {
                let split = (a.reshape_3d)(c, x, 64, HEADS as i64, t);
                cont((a.permute)(c, split, 0, 2, 1, 3))
            };
            for layer in &w.layers {
                let q = (a.scale)(c, heads(linear(x, layer.q)), 0.125);
                let k = heads(linear(x, layer.k));
                let v = transpose(heads(linear(x, layer.v)));
                let scores = (a.soft_max)(c, dot(k, q));
                x = norm(add(x, linear(merge(dot(v, scores)), layer.out)), layer.norm);
                let h = gelu(linear(x, layer.up));
                x = norm(add(x, linear(h, layer.down)), layer.final_norm);
            }
            self.output = linear(x, w.head);
            self.frames = frames;
            self.output
        })?;
        self.samples = count;
        Ok(())
    }
    pub(super) fn compute(&mut self, x: &[f32], cancel: &AtomicBool) -> Result<Vec<f32>, String> {
        if self.samples != x.len() {
            self.plan(x.len())?;
        }
        let mut logits = vec![0f32; self.frames * CLASSES];
        self.machine.set(self.input, x);
        let stop = || cancel.load(Ordering::Relaxed);
        if !self.machine.compute(stop) || stop() {
            return Err("ggml word timing failed.".into());
        }
        self.machine.get(self.output, &mut logits);
        if !logits.iter().all(|v| v.is_finite()) {
            return Err("Non-finite word timing scores.".into());
        }
        Ok(logits)
    }
}
