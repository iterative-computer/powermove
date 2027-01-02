//! BiRefNet's layers as a ggml graph: a Swin transformer looks at the picture
//! and at half of it, and a decoder builds the matte from the coarsest of what
//! it saw to the finest, with the picture itself beside it at every step.
//!
//! After the author's model (<https://github.com/ZhengPeng7/BiRefNet>, MIT,
//! © 2024 ZhengPeng) and vision.cpp's way of saying it in ggml
//! (<https://github.com/Acly/vision.cpp>, MIT, © 2025 The vision.cpp authors).
use super::SIDE;
use crate::ggml::{Api, EXACT, F16, F32, Handle, I32, Machine};
use crate::tensors::Tensors;
use std::collections::HashMap;

/// Steps the graph has room for, and the bytes of their descriptions.
pub(super) const NODES: usize = 4096;
pub(super) const ROOM: usize = 8 * 1024 * 1024;
/// The transformer's windows, and how far every other block moves them.
const WINDOW: i64 = 12;
const SHIFT: i64 = WINDOW / 2;
/// Places in a window.
const PLACES: i64 = WINDOW * WINDOW;
/// Blocks and heads of each of its stages.
const STAGES: [(usize, i64); 4] = [(2, 6), (2, 12), (18, 24), (2, 48)];
/// Bilinear, the corners on the corners.
const SMOOTH: u32 = 1 | 1 << 8;
/// What the picture's red, green and blue are on average, and how far they stray.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];

/// A tensor and its shape: for pictures width, height, channels; for the
/// transformer's tokens channels first.
#[derive(Clone, Copy)]
pub(super) struct Tensor {
    pub at: Handle,
    ne: [i64; 4],
}

pub(super) struct Weights(HashMap<String, Tensor>);

/// The half-precision number with these bits.
fn half(bits: u16) -> f32 {
    let (exponent, part) = (i32::from(bits >> 10 & 31), f32::from(bits & 1023));
    let size = match exponent {
        0 => part * 2f32.powi(-24),
        31 if part == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1024.0 + part) * 2f32.powi(exponent - 25),
    };
    if bits >> 15 == 1 { -size } else { size }
}

fn halves(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect()
}

/// What of a window of each place's neighbours counts, when a grid of `side`
/// tokens is moved by [`SHIFT`]: tokens from opposite edges don't see each other.
fn shifted(side: i64) -> Vec<u16> {
    const NOT: u16 = 0xFC00; // −∞
    let windows = (side as usize).div_ceil(WINDOW as usize);
    let window = WINDOW as usize;
    // Whether place `x` of window `w` came from the other edge.
    let wraps = |w: usize, x: usize| w + 1 == windows && x >= window - SHIFT as usize;
    let mut out = Vec::with_capacity(windows * windows * (PLACES * PLACES) as usize);
    for (down, across) in (0..windows * windows).map(|w| (w / windows, w % windows)) {
        let of = |place: usize| (wraps(down, place / window), wraps(across, place % window));
        for from in 0..PLACES as usize {
            out.extend((0..PLACES as usize).map(|to| if of(from) == of(to) { 0 } else { NOT }));
        }
    }
    out
}

/// For each two places in a window, which bias their distance has.
fn distances() -> Vec<i32> {
    let place = |i: i64| (i / WINDOW, i % WINDOW);
    (0..PLACES * PLACES)
        .map(|i| {
            let ((y0, x0), (y1, x1)) = (place(i % PLACES), place(i / PLACES));
            ((y1 - y0 + WINDOW - 1) * (2 * WINDOW - 1) + x1 - x0 + WINDOW - 1) as i32
        })
        .collect()
}

/// A batch norm's scale and shift once it has learned: one weight and one bias.
fn settled(file: &mut Tensors, name: &str, channels: usize) -> Result<[Vec<f32>; 2], String> {
    let mut part = |part: &str| Ok::<_, String>(halves(&file.bytes(&format!("{name}.{part}"), "F16", &[channels])?));
    let (weight, bias, mean, spread) = (part("weight")?, part("bias")?, part("running_mean")?, part("running_var")?);
    let scale: Vec<f32> = weight.iter().zip(&spread).map(|(w, v)| w / (v + 1e-5).sqrt()).collect();
    let shift = bias.iter().zip(&mean).zip(&scale).map(|((b, m), s)| b - m * s).collect();
    Ok([scale, shift])
}

impl Weights {
    /// Makes room for everything in `file` on the machine's device, then fills
    /// it. `go` says after each whether to go on; else there are none.
    pub fn load(file: &mut Tensors, machine: &mut Machine, go: &dyn Fn() -> bool) -> Result<Option<Self>, String> {
        let mut names: Vec<(String, Vec<usize>)> = file
            .index
            .iter()
            // The rest counts batches or teaches the network.
            .filter(|(name, entry)| entry.kind == "F16" && !name.contains(".conv_ms_spvn_") && !name.contains("_pred_"))
            .map(|(name, entry)| (name.clone(), entry.shape.clone()))
            .filter(|(name, _)| !name.ends_with(".running_mean") && !name.ends_with(".running_var"))
            .collect();
        names.sort();
        let mut all = HashMap::new();
        let mut make = |name: &str, kind, ne: [i64; 4]| {
            all.insert(name.to_owned(), Tensor { at: machine.weight(kind, ne), ne });
        };
        for (name, shape) in &names {
            let mut ne = [1; 4];
            shape.iter().rev().zip(&mut ne).for_each(|(&from, to)| *to = from as i64);
            make(name, if shape.len() == 1 { F32 } else { F16 }, ne);
        }
        make("distances", I32, [PLACES * PLACES, 1, 1, 1]);
        make("scale", F32, [3, 1, 1, 1]);
        make("shift", F32, [3, 1, 1, 1]);
        // Both sizes of the picture, at every stage.
        let sides = (0..5).map(|n| (SIDE as i64 / 4) >> n);
        let sides: Vec<(String, i64)> = sides.map(|side| (format!("shifted {side}"), side)).collect();
        for (name, side) in &sides {
            let windows = (side + WINDOW - 1) / WINDOW;
            make(name, F16, [PLACES, PLACES, 1, windows * windows]);
        }
        machine.allocate()?;

        machine.set(all["distances"].at, &distances());
        machine.set(all["scale"].at, &SPREAD.map(|spread| 1.0 / spread));
        machine.set(all["shift"].at, &[0, 1, 2].map(|i| -MEAN[i] / SPREAD[i]));
        for (name, side) in &sides {
            machine.set(all[name].at, &shifted(*side));
        }
        for (name, shape) in &names {
            if !go() {
                return Ok(None);
            }
            let (stem, part) = name.rsplit_once('.').unwrap_or((name, ""));
            if shape.len() > 1 {
                machine.set(all[name].at, &file.bytes(name, "F16", shape)?);
            } else if !file.index.contains_key(&format!("{stem}.running_mean")) {
                machine.set(all[name].at, &halves(&file.bytes(name, "F16", shape)?));
            } else if part == "weight" {
                let [scale, shift] = settled(file, stem, shape[0])?;
                machine.set(all[name].at, &scale);
                machine.set(all[&format!("{stem}.bias")].at, &shift);
            }
        }
        Ok(Some(Self(all)))
    }
}

/// The graph in the making.
pub(super) struct Graph<'a> {
    pub api: &'a Api,
    pub ctx: Handle,
    pub weights: &'a Weights,
}

// SAFETY, for every call below: the context and each tensor in it live until
// the machine plans another graph, and the shapes fit, as the file's header is
// the one this was written for (`super::HEADER`).
impl Graph<'_> {
    fn weight(&self, name: &str) -> Tensor {
        *self.weights.0.get(name).unwrap_or_else(|| panic!("the model has no {name}"))
    }

    pub fn input(&self) -> Tensor {
        let ne = [SIDE as i64, SIDE as i64, 3, 1];
        let at = unsafe { (self.api.new_tensor_4d)(self.ctx, F32, ne[0], ne[1], ne[2], ne[3]) };
        unsafe { (self.api.set_input)(at) };
        Tensor { at, ne }
    }

    fn shaped(&self, x: Tensor, ne: [i64; 4]) -> Tensor {
        Tensor { at: unsafe { (self.api.reshape_4d)(self.ctx, x.at, ne[0], ne[1], ne[2], ne[3]) }, ne }
    }

    /// Axis n of `x` becomes axis `to[n]`, and the samples lie that way.
    fn turned(&self, x: Tensor, to: [usize; 4]) -> Tensor {
        let Tensor { at, ne } = self.seen_turned(x, to);
        Tensor { at: unsafe { (self.api.cont)(self.ctx, at) }, ne }
    }

    /// As [`Self::turned`], for a step that reads any order.
    fn seen_turned(&self, x: Tensor, to: [usize; 4]) -> Tensor {
        let mut ne = [0; 4];
        (0..4).for_each(|n| ne[to[n]] = x.ne[n]);
        let [a, b, c, d] = to.map(|n| n as i32);
        Tensor { at: unsafe { (self.api.permute)(self.ctx, x.at, a, b, c, d) }, ne }
    }

    /// `ne` of `x`'s samples from `first`, each axis in steps of `step`.
    fn part(&self, x: Tensor, ne: [i64; 4], first: [i64; 4], step: [i64; 4]) -> Tensor {
        let mut apart = [4i64; 4];
        (1..4).for_each(|n| apart[n] = apart[n - 1] * x.ne[n - 1]);
        let start: i64 = (0..4).map(|n| first[n] * apart[n]).sum();
        let [_, b, c, d] = [0, 1, 2, 3].map(|n| (apart[n] * step[n]) as usize);
        let at = unsafe {
            (self.api.view_4d)(self.ctx, x.at, ne[0], ne[1], ne[2], ne[3], b, c, d, start as usize)
        };
        Tensor { at, ne }
    }

    fn joined(&self, parts: &[Tensor], axis: usize) -> Tensor {
        let join = |a: Tensor, b: &Tensor| {
            let mut ne = a.ne;
            ne[axis] += b.ne[axis];
            Tensor { at: unsafe { (self.api.concat)(self.ctx, a.at, b.at, axis as i32) }, ne }
        };
        parts[1..].iter().fold(parts[0], join)
    }

    fn add(&self, x: Tensor, y: Tensor) -> Tensor {
        Tensor { at: unsafe { (self.api.add)(self.ctx, x.at, y.at) }, ..x }
    }

    fn mul(&self, x: Tensor, y: Tensor) -> Tensor {
        Tensor { at: unsafe { (self.api.mul)(self.ctx, x.at, y.at) }, ..x }
    }

    fn relu(&self, x: Tensor) -> Tensor {
        Tensor { at: unsafe { (self.api.relu)(self.ctx, x.at) }, ..x }
    }

    pub fn sigmoid(&self, x: Tensor) -> Tensor {
        Tensor { at: unsafe { (self.api.sigmoid)(self.ctx, x.at) }, ..x }
    }

    fn halved(&self, x: Tensor) -> Tensor {
        Tensor { at: unsafe { (self.api.cast)(self.ctx, x.at, F16) }, ..x }
    }

    fn linear(&self, name: &str, x: Tensor) -> Tensor {
        let weight = self.weight(&format!("{name}.weight"));
        let at = unsafe { (self.api.mul_mat)(self.ctx, weight.at, x.at) };
        let y = Tensor { at, ne: [weight.ne[1], x.ne[1], x.ne[2], x.ne[3]] };
        match self.weights.0.get(&format!("{name}.bias")) {
            Some(bias) => self.add(y, *bias),
            None => y,
        }
    }

    fn norm(&self, name: &str, x: Tensor) -> Tensor {
        let y = Tensor { at: unsafe { (self.api.norm)(self.ctx, x.at, 1e-5) }, ..x };
        let y = self.mul(y, self.weight(&format!("{name}.weight")));
        self.add(y, self.weight(&format!("{name}.bias")))
    }

    /// One value for each of a picture's channels.
    fn by_channel(&self, name: &str) -> Tensor {
        let w = self.weight(name);
        self.shaped(w, [1, 1, w.ne[0], 1])
    }

    fn conv(&self, name: &str, x: Tensor, stride: i64) -> Tensor {
        let weight = self.weight(&format!("{name}.weight"));
        let [size, _, _, channels] = weight.ne;
        // The patches lie side by side; everything else sees its surroundings.
        let pad = if stride > 1 { 0 } else { size / 2 };
        let ([s, p], at) = ([stride as i32, pad as i32], (weight.at, x.at));
        let at = unsafe { (self.api.conv_2d_direct)(self.ctx, at.0, at.1, s, s, p, p, 1, 1) };
        let y = Tensor { at, ne: [x.ne[0] / stride, x.ne[1] / stride, channels, 1] };
        let bias = format!("{name}.bias");
        if self.weights.0.contains_key(&bias) { self.add(y, self.by_channel(&bias)) } else { y }
    }

    /// See [`settled`].
    fn batch_norm(&self, name: &str, x: Tensor) -> Tensor {
        let y = self.mul(x, self.by_channel(&format!("{name}.weight")));
        self.add(y, self.by_channel(&format!("{name}.bias")))
    }

    fn sized(&self, x: Tensor, w: i64, h: i64) -> Tensor {
        let ne = [w, h, x.ne[2], 1];
        Tensor { at: unsafe { (self.api.interpolate)(self.ctx, x.at, w, h, ne[2], 1, SMOOTH) }, ne }
    }

    /// Each window's places look at each other.
    fn attention(&self, name: &str, x: Tensor, heads: i64, shifted: Option<Tensor>) -> Tensor {
        let (api, ctx) = (self.api, self.ctx);
        let [channels, _, windows, _] = x.ne;
        let each = channels / heads;
        let all = self.linear(&format!("{name}.qkv"), x);
        let all = self.turned(self.shaped(all, [each, heads, 3, PLACES * windows]), [0, 1, 3, 2]);
        let part = |n| {
            let part = self.part(all, [each, heads, PLACES * windows, 1], [0, 0, 0, n], [1; 4]);
            self.seen_turned(self.shaped(part, [each, heads, PLACES, windows]), [0, 2, 1, 3])
        };
        let (q, k, v) = (part(0), self.halved(part(1)), self.halved(part(2)));

        let table = self.weight(&format!("{name}.relative_position_bias_table"));
        let near = unsafe { (api.get_rows)(ctx, table.at, self.weight("distances").at) };
        let near = self.shaped(Tensor { at: near, ne: [0; 4] }, [heads, PLACES, PLACES, 1]);
        let mut near = self.halved(self.seen_turned(near, [2, 0, 1, 3]));
        if let Some(shifted) = shifted {
            let ne = [PLACES, PLACES, heads, windows];
            let at = unsafe { (api.repeat_4d)(ctx, shifted.at, ne[0], ne[1], ne[2], ne[3]) };
            near = self.add(Tensor { at, ne }, near);
        }
        let scale = 1.0 / (each as f32).sqrt();
        let seen = unsafe {
            let seen = (api.flash_attn_ext)(ctx, q.at, k.at, v.at, near.at, scale, 0.0, 0.0);
            assert!((api.prec_set_acc)(seen, EXACT));
            seen
        };
        let seen = self.shaped(Tensor { at: seen, ne: [0; 4] }, [channels, PLACES, windows, 1]);
        self.linear(&format!("{name}.proj"), seen)
    }

    fn block(&self, name: &str, x: Tensor, heads: i64, moved: bool) -> Tensor {
        let (api, ctx) = (self.api, self.ctx);
        let [channels, w, h, _] = x.ne;
        let whole = |side: i64| (side + WINDOW - 1) / WINDOW * WINDOW;
        let (wide, high) = (whole(w), whole(h));
        let (across, down) = (wide / WINDOW, high / WINDOW);
        let roll = |x: Tensor, by: i64| Tensor { at: unsafe { (api.roll)(ctx, x.at, 0, by as i32, by as i32, 0) }, ..x };

        let mut y = self.norm(&format!("{name}.norm1"), x);
        if (wide, high) != (w, h) {
            let (right, below) = ((wide - w) as i32, (high - h) as i32);
            let at = unsafe { (api.pad_ext)(ctx, y.at, 0, 0, 0, right, 0, below, 0, 0) };
            y = Tensor { at, ne: [channels, wide, high, 1] };
        }
        if moved {
            y = roll(y, -SHIFT);
        }
        let y = self.turned(self.shaped(y, [channels * WINDOW, across, WINDOW, down]), [0, 2, 1, 3]);
        let y = self.shaped(y, [channels, PLACES, across * down, 1]);
        let y = self.attention(&format!("{name}.attn"), y, heads, moved.then(|| self.weight(&format!("shifted {w}"))));
        let y = self.turned(self.shaped(y, [channels * WINDOW, WINDOW, across, down]), [0, 2, 1, 3]);
        let mut y = self.shaped(y, [channels, wide, high, 1]);
        if moved {
            y = roll(y, SHIFT);
        }
        if (wide, high) != (w, h) {
            let part = self.part(y, x.ne, [0; 4], [1; 4]);
            y = Tensor { at: unsafe { (api.cont)(ctx, part.at) }, ne: x.ne };
        }
        let x = self.add(x, y);

        let y = self.linear(&format!("{name}.mlp.fc1"), self.norm(&format!("{name}.norm2"), x));
        let y = Tensor { at: unsafe { (api.gelu_erf)(ctx, y.at) }, ..y };
        self.add(x, self.linear(&format!("{name}.mlp.fc2"), y))
    }

    /// What the transformer saw in a picture after each of its stages.
    fn look(&self, picture: Tensor) -> [Tensor; 4] {
        // Channels first for its tokens, last for what comes after.
        let tokens = self.turned(self.conv("bb.patch_embed.proj", picture, 4), [1, 2, 0, 3]);
        let mut x = self.norm("bb.patch_embed.norm", tokens);
        [0, 1, 2, 3].map(|stage| {
            let (blocks, heads) = STAGES[stage];
            for block in 0..blocks {
                x = self.block(&format!("bb.layers.{stage}.blocks.{block}"), x, heads, block % 2 == 1);
            }
            let saw = self.turned(self.norm(&format!("bb.norm{stage}"), x), [2, 0, 1, 3]);
            if stage < 3 {
                // Four neighbours become one.
                let [channels, w, h, _] = x.ne;
                let of = |dx, dy| self.part(x, [channels, w / 2, h / 2, 1], [0, dx, dy, 0], [1, 2, 2, 1]);
                let four = self.joined(&[of(0, 0), of(0, 1), of(1, 0), of(1, 1)], 0);
                let name = format!("bb.layers.{stage}.downsample");
                x = self.linear(&format!("{name}.reduction"), self.norm(&format!("{name}.norm"), four));
            }
            saw
        })
    }

    /// A convolution that says for each place where its samples come from.
    fn deformed(&self, name: &str, x: Tensor) -> Tensor {
        let inner = format!("{name}.atrous_conv");
        let places = self.conv(&format!("{inner}.offset_conv"), x, 1);
        let share = self.sigmoid(self.conv(&format!("{inner}.modulator_conv"), x, 1));
        let weight = self.weight(&format!("{inner}.regular_conv.weight"));
        let pad = weight.ne[0] as i32 / 2;
        let deform = self.api.conv_2d_deform.expect("asked for when the runtime was opened");
        let at = unsafe {
            let share = (self.api.scale)(self.ctx, share.at, 2.0);
            deform(self.ctx, weight.at, x.at, places.at, share, 1, 1, pad, pad)
        };
        let y = Tensor { at, ne: [x.ne[0], x.ne[1], weight.ne[3], 1] };
        self.relu(self.batch_norm(&format!("{name}.bn"), y))
    }

    /// Looks around at several distances at once, and at everything.
    fn decoded(&self, name: &str, x: Tensor) -> Tensor {
        let normed = |conv: &str, norm: &str, x| {
            self.batch_norm(&format!("{name}.{norm}"), self.conv(&format!("{name}.{conv}"), x, 1))
        };
        let x = self.relu(normed("conv_in", "bn_in", x));
        let [w, h, channels, _] = x.ne;
        let all = self.shaped(x, [w * h, channels, 1, 1]);
        let all = Tensor { at: unsafe { (self.api.mean)(self.ctx, all.at) }, ne: [1, channels, 1, 1] };
        let all = self.shaped(all, [1, 1, channels, 1]);
        let all = self.relu(normed("dec_att.global_avg_pool.1", "dec_att.global_avg_pool.2", all));
        let near = ["aspp1", "aspp_deforms.0", "aspp_deforms.1", "aspp_deforms.2"]
            .map(|part| self.deformed(&format!("{name}.dec_att.{part}"), x));
        let x = self.joined(&[near[0], near[1], near[2], near[3], self.sized(all, w, h)], 2);
        let x = self.relu(normed("dec_att.conv1", "dec_att.bn1", x));
        normed("conv_out", "bn_out", x)
    }

    /// The picture at the size of `like`, its finer samples as more channels,
    /// beside `x`.
    fn beside(&self, x: Tensor, picture: Tensor, name: &str) -> Tensor {
        let ([w, h, ..], [whole, _, colours, _]) = (x.ne, picture.ne);
        let fine = whole / w;
        let y = self.shaped(picture, [w, fine, h, fine * colours]);
        let y = self.shaped(self.turned(y, [0, 2, 1, 3]), [w, h, fine * fine * colours, 1]);
        let y = self.conv(&format!("{name}.conv_out"), self.conv(&format!("{name}.conv1"), y, 1), 1);
        self.joined(&[x, y], 2)
    }

    /// How much of each sample of `picture` (0 to 1) is the subject.
    pub fn matte(&self, picture: Tensor) -> Tensor {
        let picture = {
            let [scale, shift] = ["scale", "shift"].map(|name| self.by_channel(name));
            self.add(self.mul(picture, scale), shift)
        };
        let saw = self.look(picture);
        let coarse = self.look(self.sized(picture, SIDE as i64 / 2, SIDE as i64 / 2));
        let [one, two, three, four] =
            [0, 1, 2, 3].map(|n| self.joined(&[saw[n], self.sized(coarse[n], saw[n].ne[0], saw[n].ne[1])], 2));
        let [w, h, ..] = four.ne;
        let four = self.joined(&[self.sized(one, w, h), self.sized(two, w, h), self.sized(three, w, h), four], 2);

        let mut x = self.decoded("squeeze_module.0", four);
        for (step, finer) in [(4, three), (3, two), (2, one)] {
            x = self.beside(x, picture, &format!("decoder.ipt_blk{}", step + 1));
            x = self.decoded(&format!("decoder.decoder_block{step}"), x);
            // Where the edges are.
            let edges = self.conv(&format!("decoder.gdt_convs_{step}.0"), x, 1);
            let edges = self.relu(self.batch_norm(&format!("decoder.gdt_convs_{step}.1"), edges));
            x = self.mul(x, self.sigmoid(self.conv(&format!("decoder.gdt_convs_attn_{step}.0"), edges, 1)));
            x = self.sized(x, finer.ne[0], finer.ne[1]);
            x = self.add(x, self.conv(&format!("decoder.lateral_block{step}.conv"), finer, 1));
        }
        x = self.decoded("decoder.decoder_block1", self.beside(x, picture, "decoder.ipt_blk2"));
        x = self.beside(self.sized(x, SIDE as i64, SIDE as i64), picture, "decoder.ipt_blk1");
        self.sigmoid(self.conv("decoder.conv_out1.0", x, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_precision_reads_back() {
        for (bits, want) in [(0x3C00, 1.0), (0xC000, -2.0), (0x3555, 0.333_251_95), (0x0001, 5.960_464_5e-8), (0x7BFF, 65504.0), (0, 0.0)] {
            assert_eq!(half(bits), want);
        }
        assert!(half(0x7C00).is_infinite() && half(0x7E00).is_nan());
    }

    #[test]
    fn opposite_edges_dont_see_each_other() {
        // 32 tokens make 3 windows of 12 with 4 more to fill the last.
        let seen = shifted(32);
        let at = |window: usize, from: usize, to: usize| seen[(window * 144 + from) * 144 + to] == 0;
        assert_eq!(seen.len(), 9 * 144 * 144);
        assert!((0..144).all(|to| at(0, 0, to)));
        // The last window of the first row: its halves are strangers.
        assert!(at(2, 0, 5) && !at(2, 0, 6) && at(2, 6, 11) && at(2, 0, 11 * 12));
        // The one in the corner has four.
        assert!(!at(8, 0, 6 * 12) && !at(8, 6, 6 * 12) && at(8, 6 * 12 + 6, 143));
    }

    #[test]
    fn two_places_share_the_bias_of_their_distance() {
        let all = distances();
        let of = |query: usize, key: usize| all[query * 144 + key];
        assert_eq!((of(0, 0), of(143, 0), of(0, 143)), (11 * 23 + 11, 22 * 23 + 22, 0));
        assert_eq!(of(13, 0), of(26, 13));
    }
}
