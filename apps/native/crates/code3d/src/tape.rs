//! Straight-line arithmetic over many items at once. A function in the code is
//! traced once into a tape; the tape then runs over batches of `W` items on all
//! cores, so a hundred thousand hairs cost about as much as one does in a
//! line-by-line interpreter. The same tape gives the same bits at any time.
use std::collections::HashMap;
use std::sync::Arc;

pub const W: usize = 256;
type Lane = [f32; W];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Op {
    // The renderer runs these by number: `look_run` in trace.wgsl.
    /// The item's index along axis `a` of the run's dimensions.
    In,
    /// A value of the enclosing tape, for a loop's body.
    Outer,
    Const,
    Add, Sub, Mul, Div, Mod, Pow, Min, Max, Atan2,
    Lt, Le, Eq,
    Select,
    Neg, Abs, Floor, Ceil, Round, Fract, Sqrt, Sin, Cos, Tan, Asin, Acos, Exp, Log, Sign,
    Noise, Hash, Cell,
    /// Buffer `b` read at index `a`, held inside its length.
    Read,
    /// Output `b` of loop `a`.
    Loop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Node {
    pub op: Op,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reduce {
    Sum,
    Min,
    Max,
}

#[derive(Debug)]
pub struct Loop {
    pub count: usize,
    pub reduce: Reduce,
    pub body: Program,
    /// The registers of the enclosing tape its `Outer` nodes stand for.
    pub captures: Vec<u32>,
}

#[derive(Default)]
pub struct Tape {
    pub nodes: Vec<Node>,
    seen: HashMap<Node, u32>,
    pub loops: Vec<Loop>,
    pub captures: Vec<u32>,
}

impl Tape {
    pub fn push(&mut self, op: Op, a: u32, b: u32, c: u32) -> u32 {
        let node = Node { op, a, b, c };
        *self.seen.entry(node).or_insert_with(|| {
            self.nodes.push(node);
            (self.nodes.len() - 1) as u32
        })
    }
    pub fn constant(&mut self, v: f32) -> u32 {
        self.push(Op::Const, v.to_bits(), 0, 0)
    }
    pub fn capture(&mut self, outer: u32) -> u32 {
        let k = self.captures.iter().position(|c| *c == outer).unwrap_or_else(|| {
            self.captures.push(outer);
            self.captures.len() - 1
        });
        self.push(Op::Outer, k as u32, 0, 0)
    }
    /// Keep what the outputs need, and reuse registers as values die.
    pub fn finish(self, outputs: &[u32]) -> (Program, Vec<u32>) {
        let nodes = self.nodes;
        let mut last = vec![0usize; nodes.len()];
        let mut live = vec![false; nodes.len()];
        for &o in outputs {
            live[o as usize] = true;
            last[o as usize] = usize::MAX;
        }
        for i in (0..nodes.len()).rev() {
            if !live[i] {
                continue;
            }
            let mut touch = |r: u32| {
                live[r as usize] = true;
                last[r as usize] = last[r as usize].max(i);
            };
            let n = nodes[i];
            match arity(n.op) {
                1 => touch(n.a),
                2 => {
                    touch(n.a);
                    touch(n.b);
                }
                3 => {
                    touch(n.a);
                    touch(n.b);
                    touch(n.c);
                }
                _ if n.op == Op::Loop => self.loops[n.a as usize].captures.iter().for_each(|&r| touch(r)),
                _ => {}
            }
        }
        let mut slot = vec![u32::MAX; nodes.len()];
        let (mut free, mut slots) = (Vec::new(), 0u32);
        let mut code = Vec::new();
        let mut constants = Vec::new();
        for (i, n) in nodes.iter().enumerate().filter(|(i, _)| live[*i]) {
            let at = |r: u32| slot[r as usize];
            let mut n2 = *n;
            let mut used: Vec<u32> = Vec::with_capacity(3);
            match arity(n.op) {
                k @ 1..=3 => {
                    n2.a = at(n.a);
                    used.push(n.a);
                    if k > 1 {
                        n2.b = at(n.b);
                        used.push(n.b);
                    }
                    if k > 2 {
                        n2.c = at(n.c);
                        used.push(n.c);
                    }
                }
                _ => {}
            }
            // A result may land on an input that dies here: every operation
            // reads an item before it writes that item.
            used.sort_unstable();
            used.dedup();
            for r in used {
                if last[r as usize] == i && nodes[r as usize].op != Op::Const {
                    free.push(slot[r as usize]);
                }
            }
            let place = if n.op == Op::Const {
                slots += 1;
                slots - 1
            } else {
                free.pop().unwrap_or_else(|| {
                    slots += 1;
                    slots - 1
                })
            };
            slot[i] = place;
            if n.op == Op::Const {
                constants.push((place, f32::from_bits(n.a)));
            } else {
                code.push((n2, place));
            }
        }
        let mut loops = self.loops;
        for l in &mut loops {
            for c in &mut l.captures {
                *c = slot[*c as usize];
            }
        }
        // A loop's captures must outlive its last output; keep them simply by
        // running the loop at its first output, before any of them is reused.
        let program = Program {
            code,
            constants,
            slots: slots as usize,
            outputs: outputs.iter().map(|&o| slot[o as usize]).collect(),
            loops,
        };
        (program, self.captures)
    }
}

fn arity(op: Op) -> usize {
    match op {
        Op::In | Op::Outer | Op::Const | Op::Loop => 0,
        Op::Neg | Op::Abs | Op::Floor | Op::Ceil | Op::Round | Op::Fract | Op::Sqrt | Op::Sin | Op::Cos | Op::Tan
        | Op::Asin | Op::Acos | Op::Exp | Op::Log | Op::Sign | Op::Read => 1,
        Op::Select | Op::Noise | Op::Cell => 3,
        _ => 2,
    }
}

#[derive(Debug, Default)]
pub struct Program {
    code: Vec<(Node, u32)>,
    constants: Vec<(u32, f32)>,
    slots: usize,
    outputs: Vec<u32>,
    loops: Vec<Loop>,
}

/// A program the renderer can run by itself at each point it sees (`look()`
/// in trace.wgsl reads this).
#[derive(Clone, Debug, PartialEq)]
pub struct Flat {
    /// Operation | register written << 8, then up to three operands of a byte
    /// each: a register, or a constant from `REGISTERS` on.
    pub code: Vec<[u32; 2]>,
    pub constants: Vec<f32>,
    pub outputs: Vec<u8>,
}
/// Values the renderer holds at once for a point.
pub const REGISTERS: usize = 32;

struct Room {
    regs: Vec<Lane>,
    loops: Vec<(bool, Vec<f32>, Option<Box<Room>>)>,
}

impl Program {
    fn room(&self) -> Room {
        let mut regs = vec![[0.; W]; self.slots.max(1)];
        for &(r, v) in &self.constants {
            regs[r as usize] = [v; W];
        }
        let loops = self
            .loops
            .iter()
            .map(|l| (false, vec![0.; W * l.body.outputs.len()], Some(Box::new(l.body.room()))))
            .collect();
        Room { regs, loops }
    }

    /// The same for the renderer, unless it is too long for that, loops or
    /// reads tables.
    pub fn flat(&self) -> Option<Flat> {
        let mut place: HashMap<u32, u32> = HashMap::new();
        let mut constants = Vec::new();
        for &(slot, v) in &self.constants {
            place.insert(slot, (REGISTERS + constants.len()) as u32);
            constants.push(v);
        }
        let mut registers = 0;
        let mut code = Vec::with_capacity(self.code.len());
        let mut work = 0;
        for (n, dst) in &self.code {
            work += match n.op {
                Op::Noise => 20,
                Op::Cell => 90,
                _ => 1,
            };
            let at = |r: u32| place.get(&r).copied();
            let operands = match arity(n.op) {
                _ if n.op == Op::In => n.a,
                0 => return None,
                _ if n.op == Op::Read => return None,
                1 => at(n.a)?,
                2 => at(n.a)? | at(n.b)? << 8,
                _ => at(n.a)? | at(n.b)? << 8 | at(n.c)? << 16,
            };
            let to = *place.entry(*dst).or_insert_with(|| {
                registers += 1;
                registers - 1
            });
            code.push([n.op as u32 | to << 8, operands]);
        }
        let outputs = self.outputs.iter().map(|o| place.get(o).map(|p| *p as u8)).collect::<Option<Vec<_>>>()?;
        let fits = registers as usize <= REGISTERS && constants.len() <= 256 - REGISTERS && work <= 3000;
        fits.then_some(Flat { code, constants, outputs })
    }

    /// Operations per item, counting what loops repeat.
    pub fn work(&self) -> usize {
        self.code.len() + self.loops.iter().map(|l| l.count * (l.body.work() + 1)).sum::<usize>()
    }

    /// Run over every item of `dims` (x fastest) into rows of `outputs`.
    pub fn run(&self, dims: [usize; 3], buffers: &[Arc<Vec<f32>>]) -> Vec<f32> {
        let (n, k) = (dims[0] * dims[1] * dims[2], self.outputs.len());
        let mut out = vec![0f32; n * k];
        if n == 0 || k == 0 {
            return out;
        }
        let cost = n.saturating_mul(self.work().max(1));
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get().min(10));
        let workers = if cost < 400_000 { 1 } else { cores };
        let batches = n.div_ceil(W);
        if workers == 1 {
            let mut room = self.room();
            for (b, chunk) in out.chunks_mut(W * k).enumerate() {
                self.batch(&mut room, b * W, dims, buffers, chunk);
            }
            return out;
        }
        // Cores differ in speed, so they take batches as they finish.
        let queue = std::sync::Mutex::new(out.chunks_mut(W * k * (batches / 256).max(1)).enumerate());
        let stride = W * (batches / 256).max(1);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut room = self.room();
                    loop {
                        let next = queue.lock().ok().and_then(|mut q| q.next());
                        let Some((g, group)) = next else { break };
                        for (b, chunk) in group.chunks_mut(W * k).enumerate() {
                            self.batch(&mut room, g * stride + b * W, dims, buffers, chunk);
                        }
                    }
                });
            }
        });
        drop(queue);
        out
    }

    fn batch(&self, room: &mut Room, first: usize, dims: [usize; 3], buffers: &[Arc<Vec<f32>>], out: &mut [f32]) {
        let k = self.outputs.len();
        let len = out.len() / k;
        self.eval(room, len, &mut |axis, lane| {
            for (j, v) in lane.iter_mut().enumerate() {
                let i = first + j;
                *v = match axis {
                    0 => i % dims[0],
                    1 => i / dims[0] % dims[1],
                    _ => i / dims[0] / dims[1],
                } as f32;
            }
        }, &[], buffers);
        for (c, &r) in self.outputs.iter().enumerate() {
            let lane = &room.regs[r as usize];
            for j in 0..len {
                out[j * k + c] = lane[j];
            }
        }
    }

    /// Run every node for the first `len` items of a batch. A short sum
    /// inside a sum would otherwise pay for a full batch at every level.
    fn eval(&self, room: &mut Room, len: usize, input: &mut dyn FnMut(u32, &mut [f32]), outer: &[f32], buffers: &[Arc<Vec<f32>>]) {
        match len {
            0..=8 => self.eval_wide::<8>(room, len, input, outer, buffers),
            9..=32 => self.eval_wide::<32>(room, len, input, outer, buffers),
            _ => self.eval_wide::<W>(room, len, input, outer, buffers),
        }
    }
    fn eval_wide<const L: usize>(&self, room: &mut Room, len: usize, input: &mut dyn FnMut(u32, &mut [f32]), outer: &[f32], buffers: &[Arc<Vec<f32>>]) {
        for l in &mut room.loops {
            l.0 = false;
        }
        for (n, dst) in &self.code {
            let d = *dst as usize;
            match n.op {
                Op::In => input(n.a, &mut room.regs[d][..L]),
                Op::Outer => room.regs[d][..L].fill(outer[n.a as usize]),
                Op::Const => {}
                Op::Loop => {
                    let k = n.a as usize;
                    if !room.loops[k].0 {
                        self.repeat(k, room, len, buffers);
                    }
                    let width = self.loops[k].body.outputs.len();
                    let (_, values, _) = &room.loops[k];
                    for (j, v) in room.regs[d][..len].iter_mut().enumerate() {
                        *v = values[j * width + n.b as usize];
                    }
                }
                Op::Read => {
                    let src: [f32; L] = head(&room.regs[n.a as usize]);
                    let data = &buffers[n.b as usize][..];
                    let top = data.len().saturating_sub(1);
                    for (v, i) in room.regs[d][..L].iter_mut().zip(src) {
                        *v = data.get((i.max(0.) as usize).min(top)).copied().unwrap_or(0.);
                    }
                }
                _ => step::<L>(&mut room.regs, n, d),
            }
        }
    }

    fn repeat(&self, k: usize, room: &mut Room, items: usize, buffers: &[Arc<Vec<f32>>]) {
        let l = &self.loops[k];
        let width = l.body.outputs.len();
        let start = match l.reduce {
            Reduce::Sum => 0.,
            Reduce::Min => f32::MAX,
            Reduce::Max => f32::MIN,
        };
        let (_, mut values, mut inner) = std::mem::replace(&mut room.loops[k], (true, vec![], None));
        let body = inner.as_mut().expect("a loop owns its room");
        let mut outer = vec![0f32; l.captures.len()];
        for item in 0..items {
            for (o, &r) in outer.iter_mut().zip(&l.captures) {
                *o = room.regs[r as usize][item];
            }
            let row = &mut values[item * width..(item + 1) * width];
            row.fill(start);
            let mut first = 0;
            while first < l.count {
                let len = W.min(l.count - first);
                l.body.eval(body, len, &mut |_, lane| {
                    for (j, v) in lane.iter_mut().enumerate() {
                        *v = (first + j) as f32;
                    }
                }, &outer, buffers);
                for (acc, &r) in row.iter_mut().zip(&l.body.outputs) {
                    let lane = &body.regs[r as usize][..len];
                    *acc = match l.reduce {
                        Reduce::Sum => lane.iter().fold(*acc, |a, b| a + b),
                        Reduce::Min => lane.iter().fold(*acc, |a, b| a.min(*b)),
                        Reduce::Max => lane.iter().fold(*acc, |a, b| a.max(*b)),
                    };
                }
                first += len;
            }
        }
        room.loops[k] = (true, values, inner);
    }
}

fn head<const L: usize>(lane: &Lane) -> [f32; L] {
    *lane.first_chunk().expect("a lane is the widest")
}

fn step<const L: usize>(regs: &mut [Lane], n: &Node, d: usize) {
    let a: [f32; L] = head(&regs[n.a as usize]);
    macro_rules! one {
        ($f:expr) => {{
            let f = $f;
            for (v, a) in regs[d][..L].iter_mut().zip(a) {
                *v = f(a);
            }
        }};
    }
    macro_rules! two {
        ($f:expr) => {{
            let (f, b) = ($f, head::<L>(&regs[n.b as usize]));
            for ((v, a), b) in regs[d][..L].iter_mut().zip(a).zip(b) {
                *v = f(a, b);
            }
        }};
    }
    macro_rules! three {
        ($f:expr) => {{
            let (f, b, c) = ($f, head::<L>(&regs[n.b as usize]), head::<L>(&regs[n.c as usize]));
            for (i, v) in regs[d][..L].iter_mut().enumerate() {
                *v = f(a[i], b[i], c[i]);
            }
        }};
    }
    match n.op {
        Op::Add => two!(|a, b| a + b),
        Op::Sub => two!(|a, b| a - b),
        Op::Mul => two!(|a, b| a * b),
        Op::Div => two!(div),
        Op::Mod => two!(modulo),
        Op::Pow => two!(pow),
        Op::Min => two!(|a: f32, b: f32| if a < b { a } else { b }),
        Op::Max => two!(|a: f32, b: f32| if a > b { a } else { b }),
        Op::Atan2 => two!(f32::atan2),
        Op::Lt => two!(|a, b| if a < b { 1. } else { 0. }),
        Op::Le => two!(|a, b| if a <= b { 1. } else { 0. }),
        Op::Eq => two!(|a, b| if a == b { 1. } else { 0. }),
        Op::Select => three!(|a, b, c| if a != 0. { b } else { c }),
        Op::Neg => one!(|a: f32| -a),
        Op::Abs => one!(f32::abs),
        Op::Floor => one!(f32::floor),
        Op::Ceil => one!(f32::ceil),
        Op::Round => one!(f32::round),
        Op::Fract => one!(|a: f32| a - a.floor()),
        Op::Sqrt => one!(|a: f32| a.max(0.).sqrt()),
        Op::Sin => one!(sin),
        Op::Cos => one!(cos),
        Op::Tan => one!(|a| div(sin(a), cos(a))),
        Op::Asin => one!(|a: f32| a.clamp(-1., 1.).asin()),
        Op::Acos => one!(|a: f32| a.clamp(-1., 1.).acos()),
        Op::Exp => one!(exp),
        Op::Log => one!(log),
        Op::Sign => one!(|a: f32| if a > 0. { 1. } else if a < 0. { -1. } else { 0. }),
        Op::Noise => three!(noise),
        Op::Cell => three!(cell),
        Op::Hash => two!(hash),
        Op::In | Op::Outer | Op::Const | Op::Read | Op::Loop => {}
    }
}

/// One operation on plain numbers: what the tape would answer.
pub fn fold(op: Op, a: f32, b: f32, c: f32) -> f32 {
    let mut regs = [[a; W], [b; W], [c; W], [0.; W]];
    step::<8>(&mut regs, &Node { op, a: 0, b: 1, c: 2 }, 3);
    regs[3][0]
}

// Written without tables, branches or calls so the compiler runs eight at a time.
#[inline(always)]
fn div(a: f32, b: f32) -> f32 {
    if b == 0. { 0. } else { a / b }
}
#[inline(always)]
fn modulo(a: f32, b: f32) -> f32 {
    if b == 0. { 0. } else { a - b * (a / b).floor() }
}
#[inline(always)]
fn wave(x: f32, shift: f32) -> f32 {
    let k = (x * std::f32::consts::FRAC_1_PI + shift).round() - shift;
    let r = ((x - k * 3.140_625) - k * 9.670_257_6e-4) - k * 6.277_114e-7;
    let r2 = r * r;
    let p = r + r * r2 * (-0.166_666_57 + r2 * (8.333_026e-3 + r2 * (-1.980_741e-4 + r2 * 2.601_903e-6)));
    let odd = ((k + shift) as i32 & 1) as f32;
    p * (1. - 2. * odd)
}
#[inline(always)]
fn sin(x: f32) -> f32 {
    wave(x, 0.)
}
#[inline(always)]
fn cos(x: f32) -> f32 {
    // cos x = sin(x + π/2), reduced about the odd half-turns.
    wave(x, 0.5)
}
#[inline(always)]
fn exp(x: f32) -> f32 {
    let x = x.clamp(-87., 88.);
    let k = (x * std::f32::consts::LOG2_E).round();
    let r = (x - k * 0.693_359_4) + k * 2.121_944_4e-4;
    let p = 1. + r * (1. + r * (0.5 + r * (0.166_665_8 + r * (0.041_665_73 + r * (8.301_1e-3 + r * 1.394e-3)))));
    p * f32::from_bits((((k as i32) + 127) as u32) << 23)
}
#[inline(always)]
fn log(x: f32) -> f32 {
    let x = if x > 1e-37 { x } else { 1e-37 };
    let bits = x.to_bits() as i32;
    let e = (bits - 0x3f35_04f3) >> 23;
    let m = f32::from_bits((bits - (e << 23)) as u32) - 1.;
    let s = m / (2. + m);
    let z = s * s;
    let p = 2. * s * (1. + z * (0.333_333_33 + z * (0.2 + z * (0.142_857_15 + z * 0.111_111_11))));
    p + e as f32 * std::f32::consts::LN_2
}
#[inline(always)]
fn pow(a: f32, b: f32) -> f32 {
    if a > 0. { exp(b * log(a)) } else { 0. }
}
#[inline(always)]
fn mix_bits(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}
#[inline(always)]
fn hash(a: f32, b: f32) -> f32 {
    // Two zeros of different sign are the same number.
    let bits = |v: f32| if v == 0. { 0 } else { v.to_bits() as i32 };
    let h = mix_bits(bits(a), bits(b), 0x51f1);
    (h >> 8) as f32 * (1. / 16_777_216.)
}
#[inline(always)]
fn slope(h: u32, x: f32, y: f32, z: f32) -> f32 {
    let g = |s: u32| ((h >> s) & 1023) as f32 * (2. / 1023.) - 1.;
    g(0) * x + g(10) * y + g(20) * z
}
/// Smooth gradient noise in about -1..1, 0 at whole numbers.
#[inline(always)]
fn noise(x: f32, y: f32, z: f32) -> f32 {
    let (xf, yf, zf) = (x.floor(), y.floor(), z.floor());
    let (i, j, k) = (xf as i32, yf as i32, zf as i32);
    let (x, y, z) = (x - xf, y - yf, z - zf);
    let ease = |t: f32| t * t * t * (t * (t * 6. - 15.) + 10.);
    let (u, v, w) = (ease(x), ease(y), ease(z));
    let at = |a: i32, b: i32, c: i32| {
        slope(mix_bits(i.wrapping_add(a), j.wrapping_add(b), k.wrapping_add(c)), x - a as f32, y - b as f32, z - c as f32)
    };
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let near = l(l(at(0, 0, 0), at(1, 0, 0), u), l(at(0, 1, 0), at(1, 1, 0), u), v);
    let far = l(l(at(0, 0, 1), at(1, 0, 1), u), l(at(0, 1, 1), at(1, 1, 1), u), v);
    l(near, far, w) * 1.35
}
/// Distance to the nearest of one scattered point per unit cube.
#[inline(always)]
fn cell(x: f32, y: f32, z: f32) -> f32 {
    let (xf, yf, zf) = (x.floor(), y.floor(), z.floor());
    let mut best = 9f32;
    for a in -1..=1 {
        for b in -1..=1 {
            for c in -1..=1 {
                let h = mix_bits((xf as i32).wrapping_add(a), (yf as i32).wrapping_add(b), (zf as i32).wrapping_add(c));
                let o = |s: u32| ((h >> s) & 1023) as f32 / 1023.;
                let d = [xf + a as f32 + o(0) - x, yf + b as f32 + o(10) - y, zf + c as f32 + o(20) - z];
                let q = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                best = if q < best { q } else { best };
            }
        }
    }
    best.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fast_functions_match_the_exact_ones() {
        for i in -4000..4000 {
            let x = i as f32 * 0.01;
            assert!((sin(x) - x.sin()).abs() < 2e-5, "sin {x}: {} {}", sin(x), x.sin());
            assert!((cos(x) - x.cos()).abs() < 2e-5, "cos {x}: {} {}", cos(x), x.cos());
            assert!((exp(x * 0.5) / (x * 0.5).exp() - 1.).abs() < 1e-4, "exp {x}");
            if x > 0. {
                assert!((log(x) - x.ln()).abs() < 2e-5 * x.ln().abs().max(1.), "log {x}");
                assert!((pow(x, 1.7) / x.powf(1.7) - 1.).abs() < 1e-3, "pow {x}");
            }
        }
    }
    #[test]
    fn registers_are_reused_without_changing_answers() {
        let mut t = Tape::default();
        let i = t.push(Op::In, 0, 0, 0);
        let two = t.constant(2.);
        let mut v = i;
        for _ in 0..50 {
            let m = t.push(Op::Mul, v, two, 0);
            v = t.push(Op::Sub, m, v, 0);
            v = t.push(Op::Add, v, two, 0);
        }
        let (p, _) = t.finish(&[v, i]);
        assert!(p.slots <= 5, "{}", p.slots);
        let out = p.run([1000, 3, 1], &[]);
        for n in 0..3000 {
            let x = (n % 1000) as f32;
            assert_eq!(out[n * 2 + 1], x);
            assert_eq!(out[n * 2], x + 100.);
        }
    }
}
