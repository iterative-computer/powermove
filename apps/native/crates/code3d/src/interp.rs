//! Runs the code. Statements run once with ordinary numbers; a function handed
//! to a shape is traced into a tape and runs for every point at once.
use crate::ast::{self, E, Func, Param, S, X};
use crate::geo::{self, Geo, P3};
use crate::material::{self, FIELDS, Material, PRESETS};
use crate::tape::{Flat, Loop, Op, Reduce, Tape, fold};
use crate::{Sky, Error, Inputs, Knob, Look, MAX_TRIANGLES, Part, Result, Scene, Volume};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug)]
enum Num {
    /// A plain number, and whether it came from the time.
    C(f64, bool),
    /// A register of the tape at this depth.
    R(u32, u32),
}
#[derive(Clone)]
enum V {
    N(Num),
    Vec(Rc<[Num]>),
    Str(Rc<str>),
    List(Rc<Vec<V>>),
    Rec(Rc<Vec<(Rc<str>, V)>>),
    Fn(Rc<Closure>),
    Built(&'static str),
    Shape(usize),
    Sim(Rc<Sim>),
    Nil,
}
struct Closure {
    func: Rc<Func>,
    env: Env,
    library: bool,
}
#[derive(Clone)]
struct Env(Rc<Scope>);
struct Scope {
    vars: RefCell<Vec<(Rc<str>, V)>>,
    parent: Option<Env>,
}
impl Env {
    fn child(&self) -> Env {
        Env(Rc::new(Scope { vars: RefCell::default(), parent: Some(self.clone()) }))
    }
    fn get(&self, name: &str) -> Option<V> {
        let mut e = self;
        loop {
            if let Some((_, v)) = e.0.vars.borrow().iter().rev().find(|(n, _)| &**n == name) {
                return Some(v.clone());
            }
            e = e.0.parent.as_ref()?;
        }
    }
    fn own(&self, name: &str) -> Option<V> {
        self.0.vars.borrow().iter().find(|(n, _)| &**n == name).map(|(_, v)| v.clone())
    }
    fn owner(&self, name: &str) -> Option<Env> {
        let mut e = self;
        loop {
            if e.0.vars.borrow().iter().any(|(n, _)| &**n == name) {
                return Some(e.clone());
            }
            e = e.0.parent.as_ref()?;
        }
    }
    fn put(&self, name: Rc<str>, v: V) {
        let mut vars = self.0.vars.borrow_mut();
        match vars.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = v,
            None => vars.push((name, v)),
        }
    }
}
/// Assignments made in one side of a choice, with what they replaced.
type Changes = Vec<(Env, Rc<str>, V)>;
enum Flow {
    Go,
    Out(V),
}

/// How a returned value is laid out in a row of numbers.
#[derive(Clone)]
enum Form {
    N,
    Vec(usize),
    List(Vec<Form>),
    Rec(Vec<(Rc<str>, Form)>),
}
struct Sim {
    form: Form,
    width: usize,
    count: usize,
    buffer: u32,
}

struct Shape {
    geo: Arc<Geo>,
    /// Colour per vertex as written (screen values).
    colors: Vec<P3>,
    palette: Vec<Option<Material>>,
    faces: Vec<u16>,
    places: Vec<([f32; 12], u16)>,
    volume: Option<Volume>,
    drawn: bool,
    apart: f32,
    /// Built from the time, so its triangles move.
    moves: bool,
    /// A round shape again with fewer sides, unless its code chose them.
    fewer: Option<Fewer>,
    look: Option<Arc<Look>>,
    rest: Option<Arc<Geo>>,
}
/// Colours, palette, palette index per triangle, and the exact look.
type Painted = (Vec<P3>, Vec<Option<Material>>, Vec<u16>, Option<Arc<Look>>);
type Fewer = Rc<dyn Fn(usize) -> Geo>;

struct Run<'a> {
    src: &'a str,
    inputs: &'a Inputs,
    time: Num,
    tapes: Vec<Tape>,
    buffers: Vec<Arc<Vec<f32>>>,
    shapes: Vec<Shape>,
    knobs: Vec<(String, Knob)>,
    wants: Vec<String>,
    letters: Vec<crate::Letters>,
    log: Vec<String>,
    logs: Vec<Changes>,
    /// Statements and calls left before the code is stopped.
    fuel: usize,
    points: usize,
    depth: usize,
    uses_time: bool,
    /// Whether the code reads how long its layer lasts.
    uses_length: bool,
    /// Surfaces, and lines, fine enough to make coarser for a moving picture.
    fine: [bool; 2],
    /// Never make a surface coarser.
    whole: bool,
    /// Something was strewn over a surface that is, or could be, coarser.
    strewn: bool,
    /// Items the shape being built has, for `on`.
    count: usize,
    /// Inside a stepped function: the buffer of moving values, their names.
    stepping: Option<(u32, Vec<String>)>,
    in_library: usize,
    spreads: Vec<Arc<Vec<(u32, f32, f32)>>>,
    /// Their buffers, by shape and count.
    tables: Vec<(String, u32)>,
    /// Surface samples settled at time 0, so nothing slides as a shape moves.
    settled: Option<Vec<Arc<Vec<(u32, f32, f32)>>>>,
    settling: bool,
    sims: usize,
    key: u64,
    sky: Option<Arc<Sky>>,
    /// Sums are written out, for a program that cannot loop.
    unroll: bool,
}

const BUILT: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "exp", "log", "sqrt", "abs", "floor", "ceil", "round", "fract",
    "sign", "pow", "mod", "min", "max", "clamp", "mix", "lerp", "step", "smoothstep", "length", "distance", "normalize",
    "dot", "cross", "reflect", "vec2", "vec3", "vec4", "noise", "fbm", "curl", "cell", "rnd", "rnd3", "hash", "rotX",
    "rotY", "rotZ", "rot2", "smin", "smax", "sdBox", "sdTorus", "sdCapsule", "hsv", "sum", "surf", "solid", "lines",
    "copies", "volume", "warp", "on", "layer", "sim", "box", "sphere", "cyl", "cone", "torus", "capsule", "plane",
    "lathe", "prism", "text", "sky", "print", "bounds", "degrees", "radians", "range",
];
/// Triangles all the copies of a round shape share before it is simplified.
const EASY: usize = 1_500_000;
/// Items one list can hold.
const LONGEST: usize = 1_000_000;
/// The most triangles one shape has while the picture moves, and cells across.
const MOVING: usize = 48_000;
const MOVING_CELLS: usize = 128;
/// A ball with fewer sides than this is a mere dot.
const DOT: usize = 4;
/// Texels around the horizon.
const SKY: usize = 1536;
const LIBRARY: &str = include_str!("library.js");

fn hash_bytes(h: u64, b: &[u8]) -> u64 {
    b.iter().fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// `name = 5`, `name = -5` or `name = #f80` at the top of the code.
fn knob_of(s: &S) -> Option<(&Rc<str>, &X, Knob)> {
    let (S::Let(name, x) | S::Set(X { e: E::Var(name), .. }, None, x)) = s else { return None };
    let knob = match &x.e {
        E::Num(n) => Knob::Number(*n),
        E::Neg(x) if matches!(x.e, E::Num(_)) => Knob::Number(match x.e { E::Num(n) => -n, _ => 0. }),
        E::Str(s) if color(s).is_some() => Knob::Color(s.to_string()),
        _ => return None,
    };
    Some((name, x, knob))
}
/// Where each control's value is written.
pub fn knob_text(src: &str, code: &[S]) -> Vec<(String, std::ops::Range<usize>)> {
    let names = knobs(code);
    code.iter().filter_map(knob_of).filter(|(n, ..)| names.iter().any(|(m, _)| **m == ***n)).map(|(name, x, _)| {
        let from = x.at as usize;
        let b = src.as_bytes();
        let mut to = from + 1;
        if matches!(b[from], b'"' | b'\'' | b'`') {
            while to < b.len() && b[to - 1] != b[from] || to == from + 1 {
                to += 1;
            }
        } else {
            while to < b.len() && (b[to].is_ascii_alphanumeric() || matches!(b[to], b'.' | b'_' | b' ') && b[from] == b'-' && to == from + 1 || matches!(b[to], b'.' | b'_') || matches!(b[to], b'-' | b'+') && matches!(b[to - 1], b'e' | b'E') && b[from] != b'#') {
                to += 1;
            }
        }
        (name.to_string(), from..to)
    }).collect()
}
pub fn knobs(code: &[S]) -> Vec<(String, Knob)> {
    let mut out: Vec<(String, Knob)> = Vec::new();
    for (name, _, knob) in code.iter().filter_map(knob_of) {
        if !out.iter().any(|(n, _)| **n == **name) {
            out.push((name.to_string(), knob));
        }
    }
    // A name the code sets again is a variable, not a control.
    fn count(code: &[S], name: &str) -> usize {
        code.iter().map(|s| match s {
            S::Let(n, _) => usize::from(&**n == name),
            S::Set(x, ..) => usize::from(matches!(&x.e, E::Var(n) if &**n == name)),
            S::Range { body, .. } | S::Each(_, _, body) => count(body, name),
            S::If(_, a, b) => count(a, name) + count(b, name),
            _ => 0,
        }).sum()
    }
    out.retain(|(n, _)| count(code, n) == 1);
    out
}

pub fn library(name: &str) -> Option<String> {
    let mut chunks: Vec<&str> = LIBRARY.split("\n\n").map(str::trim).filter(|c| !c.is_empty()).collect();
    chunks.retain(|c| name.is_empty() || c.lines().any(|l| l.starts_with(&format!("{name} =")) || l.starts_with(&format!("{name}="))));
    (!chunks.is_empty()).then(|| chunks.join("\n\n"))
}
/// Parsing the library once a thread is enough.
fn library_code() -> Result<Rc<Vec<S>>> {
    thread_local!(static PARSED: RefCell<Option<Rc<Vec<S>>>> = const { RefCell::new(None) });
    PARSED.with(|p| {
        if p.borrow().is_none() {
            *p.borrow_mut() = Some(Rc::new(ast::parse(LIBRARY)?));
        }
        Ok(p.borrow().clone().expect("just parsed"))
    })
}

pub fn build(code: &str, inputs: &Inputs) -> Result<Scene> {
    let program = ast::parse(code)?;
    let mut key = hash_bytes(0xcbf2_9ce4_8422_2325, code.as_bytes());
    for (n, k) in &inputs.knobs {
        // A moving control is told apart by its track, not its value now.
        if !inputs.moving.contains(n) {
            key = hash_bytes(key, format!("{n}={k:?};").as_bytes());
        }
    }
    key = hash_bytes(key, &inputs.track_key.to_le_bytes());
    for (n, g) in &inputs.layers {
        key = hash_bytes(key, n.as_bytes());
        key = hash_bytes(key, &g.positions.len().to_le_bytes());
        for p in g.positions.iter().step_by((g.positions.len() / 64).max(1)) {
            key = p.iter().fold(key, |k, v| hash_bytes(k, &v.to_bits().to_le_bytes()));
        }
    }
    // Things strewn over a surface sit on its triangles, so a coarser one
    // would move them: such a scene keeps its surfaces whole.
    let words = hash_bytes(0xcbf2_9ce4_8422_2325, code.as_bytes());
    let whole = inputs.light && kept(&WHOLE, words).is_some();
    let mut run = Run::new(code, inputs, key);
    run.whole = whole;
    let mut result = run.program(&program);
    if run.strewn && inputs.light && !whole {
        keep(&WHOLE, words, ());
        run = Run::new(code, inputs, key);
        run.whole = true;
        result = run.program(&program);
    }
    result?;
    run.finish()
}

fn c(v: f64) -> Num {
    Num::C(v, false)
}
fn n(v: f64) -> V {
    V::N(c(v))
}

/// Kept steps of a simulation and surface samples, across frames.
struct Kept<T> {
    entries: Vec<(u64, T)>,
}
type Steps = Vec<(usize, Arc<Vec<f32>>)>;
static STEPS: OnceLock<Mutex<Kept<Steps>>> = OnceLock::new();
/// Scenes with things strewn over a fine surface.
static WHOLE: OnceLock<Mutex<Kept<()>>> = OnceLock::new();
static SETTLED: OnceLock<Mutex<Kept<Vec<Arc<Vec<(u32, f32, f32)>>>>>> = OnceLock::new();
fn kept<T: Clone>(store: &OnceLock<Mutex<Kept<T>>>, key: u64) -> Option<T> {
    let mut store = store.get_or_init(|| Mutex::new(Kept { entries: vec![] })).lock().ok()?;
    let k = store.entries.iter().position(|(q, _)| *q == key)?;
    let entry = store.entries.remove(k);
    let value = entry.1.clone();
    store.entries.push(entry);
    Some(value)
}
fn keep<T>(store: &OnceLock<Mutex<Kept<T>>>, key: u64, value: T) {
    if let Ok(mut store) = store.get_or_init(|| Mutex::new(Kept { entries: vec![] })).lock() {
        store.entries.retain(|(q, _)| *q != key);
        store.entries.push((key, value));
        if store.entries.len() > 16 {
            store.entries.remove(0);
        }
    }
}

impl<'a> Run<'a> {
    fn new(src: &'a str, inputs: &'a Inputs, key: u64) -> Self {
        Run {
            src,
            inputs,
            time: Num::C(inputs.time, true),
            tapes: vec![],
            buffers: vec![],
            shapes: vec![],
            knobs: vec![],
            wants: vec![],
            letters: vec![],
            log: vec![],
            logs: vec![],
            fuel: 3_000_000,
            points: 0,
            depth: 0,
            uses_time: false,
            uses_length: false,
            fine: [false; 2],
            whole: false,
            strewn: false,
            count: 0,
            stepping: None,
            in_library: 0,
            spreads: vec![],
            tables: vec![],
            settled: None,
            settling: false,
            sims: 0,
            key,
            sky: None,
            unroll: false,
        }
    }
    fn program(&mut self, code: &[S]) -> Result<()> {
        let root = Env(Rc::new(Scope { vars: RefCell::default(), parent: None }));
        self.in_library = 1;
        self.exec(&library_code()?, &root)?;
        self.in_library = 0;
        self.knobs = knobs(code);
        let top = root.child();
        self.exec(code, &top)?;
        Ok(())
    }
    fn finish(mut self) -> Result<Scene> {
        let mut scene = Scene { moves: self.uses_time, lasts: self.uses_length, heavy: self.fine[1] || self.fine[0] && !self.strewn, knobs: self.knobs, wants: self.wants, letters: self.letters, log: self.log, sky: self.sky, ..Scene::default() };
        for s in std::mem::take(&mut self.shapes) {
            if !s.drawn {
                continue;
            }
            if let Some(v) = s.volume {
                scene.volumes.push(v);
            } else if !s.geo.triangles.is_empty() {
                scene.parts.push(Part {
                    colors: s.colors.iter().map(|c| material::linear(*c)).collect(),
                    geo: s.geo,
                    materials: s.palette,
                    faces: s.faces,
                    places: s.places,
                    rest: s.rest.filter(|_| s.look.is_some()),
                    look: s.look,
                    apart: s.apart,
                });
            }
        }
        // Copies share one shape, so many cost far less than as many shapes.
        let own: usize = scene.parts.iter().map(|p| p.geo.triangles.len()).sum();
        if own > MAX_TRIANGLES || scene.triangles() > MAX_TRIANGLES * 4 {
            return Err(Error::plain(format!(
                "{} triangles is over the limit of {MAX_TRIANGLES}, or {} in copies; lower n",
                scene.triangles(),
                MAX_TRIANGLES * 4
            )));
        }
        Ok(scene)
    }
    fn err<T>(&self, at: u32, m: impl Into<String>) -> Result<T> {
        // Inside a ready-made function the place would be in the library.
        Err(if self.in_library > 0 { Error::plain(m) } else { Error::at(self.src, at, m) })
    }
    fn note(&mut self, at: u32, m: &str) {
        let line = Error::at(self.src, at, m).0;
        if self.log.len() < 20 && !self.log.contains(&line) {
            self.log.push(line);
        }
    }
    fn burn(&mut self, at: u32) -> Result<()> {
        self.fuel = self.fuel.saturating_sub(1);
        if self.fuel == 0 {
            return self.err(at, "Too much work outside shapes; give the loop to lines, copies or surf");
        }
        Ok(())
    }

    /// Pays for a list of `len` items made from others, which a loop could
    /// otherwise grow until the memory is gone.
    fn grow(&mut self, len: usize, at: u32) -> Result<()> {
        if len > LONGEST {
            return self.err(at, format!("A list holds at most {LONGEST} items"));
        }
        self.fuel = self.fuel.saturating_sub(len / 256);
        self.burn(at)
    }

    // Numbers.
    fn lower(&mut self, v: Num, at: u32) -> Result<u32> {
        let cur = self.tapes.len() as u32;
        match v {
            Num::C(v, timed) => {
                if timed && self.stepping.is_some() {
                    return self.err(at, "sim steps through time itself: read t inside its step function, not a value made from t before it");
                }
                Ok(self.tapes[cur as usize - 1].constant(v as f32))
            }
            Num::R(d, id) if d == cur => Ok(id),
            Num::R(d, mut id) if d < cur => {
                for level in d..cur {
                    id = self.tapes[level as usize].capture(id);
                }
                Ok(id)
            }
            Num::R(..) => self.err(at, "A value made for each point cannot be used outside that function"),
        }
    }
    fn op(&mut self, op: Op, a: Num, b: Num, d: Num, at: u32) -> Result<Num> {
        if let (Num::C(x, p), Num::C(y, q), Num::C(z, r)) = (a, b, d) {
            let v = match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
                Op::Div => if y == 0. { 0. } else { x / y },
                Op::Mod => if y == 0. { 0. } else { x - y * (x / y).floor() },
                Op::Min => x.min(y),
                Op::Max => x.max(y),
                Op::Neg => -x,
                Op::Floor => x.floor(),
                Op::Ceil => x.ceil(),
                Op::Round => x.round(),
                Op::Fract => x - x.floor(),
                Op::Abs => x.abs(),
                Op::Lt => f64::from(x < y),
                Op::Le => f64::from(x <= y),
                Op::Eq => f64::from(x == y),
                Op::Sin => x.sin(),
                Op::Cos => x.cos(),
                Op::Sqrt => x.max(0.).sqrt(),
                Op::Pow if x < 0. && y.fract() == 0. => x.powf(y),
                Op::Pow => x.max(0.).powf(y),
                Op::Select => if x != 0. { y } else { z },
                _ => f64::from(fold(op, x as f32, y as f32, z as f32)),
            };
            if !v.is_finite() {
                return self.err(at, "This is not a finite number");
            }
            return Ok(Num::C(v, p || q || r));
        }
        let is = |n: Num, v: f64| matches!(n, Num::C(x, false) if x == v);
        match op {
            Op::Add if is(a, 0.) => return Ok(b),
            Op::Add | Op::Sub if is(b, 0.) => return Ok(a),
            Op::Mul if is(a, 1.) => return Ok(b),
            Op::Mul | Op::Div if is(b, 1.) => return Ok(a),
            Op::Mul if is(a, 0.) || is(b, 0.) => return Ok(c(0.)),
            Op::Select => {
                if let Num::C(x, _) = a {
                    return Ok(if x != 0. { b } else { d });
                }
            }
            Op::Pow => {
                if let Num::C(p, _) = b {
                    if p == 0.5 {
                        return self.op(Op::Sqrt, a, c(0.), c(0.), at);
                    }
                    if p.fract() == 0. && (0. ..=8.).contains(&p) {
                        let mut out = c(1.);
                        for _ in 0..p as usize {
                            out = self.op(Op::Mul, out, a, c(0.), at)?;
                        }
                        return Ok(out);
                    }
                }
            }
            _ => {}
        }
        if self.tapes.last().is_some_and(|t| t.nodes.len() > 60_000) {
            return self.err(at, "This function is too long; use sum(n, j => …) for long loops");
        }
        let a = self.lower(a, at)?;
        let two = !matches!(op, Op::Neg | Op::Abs | Op::Floor | Op::Ceil | Op::Round | Op::Fract | Op::Sqrt | Op::Sin
            | Op::Cos | Op::Tan | Op::Asin | Op::Acos | Op::Exp | Op::Log | Op::Sign);
        let b = if two { self.lower(b, at)? } else { 0 };
        let d = if matches!(op, Op::Select | Op::Noise | Op::Cell) { self.lower(d, at)? } else { 0 };
        let depth = self.tapes.len() as u32;
        let tape = self.tapes.last_mut().expect("lowering needs a tape");
        Ok(Num::R(depth, tape.push(op, a, b, d)))
    }
    fn bin(&mut self, op: Op, a: Num, b: Num, at: u32) -> Result<Num> {
        self.op(op, a, b, c(0.), at)
    }
    fn un(&mut self, op: Op, a: Num, at: u32) -> Result<Num> {
        self.op(op, a, c(0.), c(0.), at)
    }
    fn read(&mut self, buffer: u32, index: Num, at: u32) -> Result<Num> {
        if self.tapes.is_empty() {
            let Num::C(i, _) = index else { return self.err(at, "Bad index") };
            let data = &self.buffers[buffer as usize];
            let v = data.get((i.max(0.) as usize).min(data.len().saturating_sub(1))).copied().unwrap_or(0.);
            return Ok(Num::C(f64::from(v), true));
        }
        let i = self.lower(index, at)?;
        let depth = self.tapes.len() as u32;
        Ok(Num::R(depth, self.tapes.last_mut().expect("a tape").push(Op::Read, i, buffer, 0)))
    }
    fn buffer(&mut self, data: Vec<f32>) -> u32 {
        self.buffers.push(Arc::new(data));
        (self.buffers.len() - 1) as u32
    }

    // Values.
    fn nums(&self, v: &V, at: u32) -> Result<Vec<Num>> {
        match v {
            V::N(a) => Ok(vec![*a]),
            V::Vec(a) => Ok(a.to_vec()),
            V::Str(s) => match color(s) {
                Some(rgb) => Ok(rgb.map(|v| c(f64::from(v))).to_vec()),
                None => self.err(at, format!("Expected numbers, not \"{s}\"")),
            },
            other => self.err(at, format!("Expected numbers, not {}", kind(other))),
        }
    }
    fn num(&self, v: &V, at: u32) -> Result<Num> {
        match v {
            V::N(a) => Ok(*a),
            V::Vec(a) if a.len() == 1 => Ok(a[0]),
            other => self.err(at, format!("Expected one number, not {}", kind(other))),
        }
    }
    fn plain(&self, v: &V, at: u32) -> Result<f64> {
        match self.num(v, at)? {
            Num::C(v, _) => Ok(v),
            Num::R(..) => self.err(at, "This must be the same for every point, such as a count or a loop's end"),
        }
    }
    fn count_of(&self, v: &V, at: u32, top: usize) -> Result<usize> {
        let v = self.plain(v, at)?;
        if !(0. ..=top as f64).contains(&v) {
            return self.err(at, format!("Expected 0 to {top}, got {v}"));
        }
        Ok(v.round() as usize)
    }
    fn triple(&self, v: &V, at: u32) -> Result<[Num; 3]> {
        let a = self.nums(v, at)?;
        match a.len() {
            1 => Ok([a[0]; 3]),
            3 | 4 => Ok([a[0], a[1], a[2]]),
            2 => Ok([a[0], a[1], c(0.)]),
            _ => self.err(at, "Expected a [x, y, z]"),
        }
    }
    fn fixed(&self, v: &V, at: u32) -> Result<P3> {
        let a = self.triple(v, at)?;
        let mut out = [0.; 3];
        for (o, a) in out.iter_mut().zip(a) {
            *o = self.plain(&V::N(a), at)? as f32;
        }
        Ok(out)
    }
    fn zip(&mut self, a: &V, b: &V, at: u32, f: &mut dyn FnMut(&mut Self, Num, Num) -> Result<Num>) -> Result<V> {
        if let (V::N(a), V::N(b)) = (a, b) {
            return Ok(V::N(f(self, *a, *b)?));
        }
        let (x, y) = (self.nums(a, at)?, self.nums(b, at)?);
        let len = x.len().max(y.len());
        if (x.len() != len && x.len() != 1) || (y.len() != len && y.len() != 1) {
            return self.err(at, format!("Sizes differ: {} and {} numbers", x.len(), y.len()));
        }
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            out.push(f(self, x[i.min(x.len() - 1)], y[i.min(y.len() - 1)])?);
        }
        Ok(V::Vec(out.into()))
    }
    fn each(&mut self, a: &V, at: u32, f: &mut dyn FnMut(&mut Self, Num) -> Result<Num>) -> Result<V> {
        if let V::N(a) = a {
            return Ok(V::N(f(self, *a)?));
        }
        let x = self.nums(a, at)?;
        Ok(V::Vec(x.into_iter().map(|v| f(self, v)).collect::<Result<Vec<_>>>()?.into()))
    }
    fn dot(&mut self, a: &[Num], b: &[Num], at: u32) -> Result<Num> {
        let mut out = c(0.);
        for (a, b) in a.iter().zip(b) {
            let m = self.bin(Op::Mul, *a, *b, at)?;
            out = self.bin(Op::Add, out, m, at)?;
        }
        Ok(out)
    }
    fn length(&mut self, a: &[Num], at: u32) -> Result<Num> {
        if let [a] = a {
            return self.un(Op::Abs, *a, at);
        }
        let d = self.dot(a, a, at)?;
        self.un(Op::Sqrt, d, at)
    }
    fn choose(&mut self, cond: Num, a: &V, b: &V, at: u32) -> Result<V> {
        Ok(match (a, b) {
            (V::Nil, V::Nil) => V::Nil,
            (V::Shape(a), V::Shape(b)) if a == b => V::Shape(*a),
            (V::Fn(a), V::Fn(b)) if Rc::ptr_eq(a, b) => V::Fn(a.clone()),
            (V::Sim(a), V::Sim(b)) if Rc::ptr_eq(a, b) => V::Sim(a.clone()),
            (V::Rec(a), V::Rec(b)) => {
                let mut out = Vec::new();
                for (k, x) in a.iter() {
                    let Some((_, y)) = b.iter().find(|(q, _)| q == k) else {
                        return self.err(at, format!("Both sides of a choice need {k}"));
                    };
                    out.push((k.clone(), self.choose(cond, x, y, at)?));
                }
                V::Rec(Rc::new(out))
            }
            (V::List(a), V::List(b)) if a.len() == b.len() => {
                let items = a.iter().zip(b.iter()).map(|(a, b)| self.choose(cond, a, b, at)).collect::<Result<_>>()?;
                V::List(Rc::new(items))
            }
            _ => self.zip(a, b, at, &mut |s, a, b| s.op(Op::Select, cond, a, b, at))?,
        })
    }
    fn truth(&self, v: &V) -> Option<bool> {
        match v {
            V::N(Num::C(v, _)) => Some(*v != 0.),
            V::N(Num::R(..)) => None,
            V::Nil => Some(false),
            _ => Some(true),
        }
    }

    // Statements.
    fn assign(&mut self, env: &Env, name: Rc<str>, v: V) {
        if let Some(log) = self.logs.last_mut() {
            // A name first given a value in here is gone when the choice is
            // over, so there is nothing to choose between.
            if let Some(old) = env.own(&name)
                && !log.iter().any(|(e, n, _)| Rc::ptr_eq(&e.0, &env.0) && *n == name)
            {
                log.push((env.clone(), name.clone(), old));
            }
        }
        env.put(name, v);
    }
    fn exec(&mut self, code: &[S], env: &Env) -> Result<Flow> {
        for (k, s) in code.iter().enumerate() {
            match s {
                S::Let(name, x) => {
                    let v = self.named(name, x, env)?;
                    self.assign(env, name.clone(), v);
                }
                S::Unpack(names, fields, x) => {
                    let v = self.eval(x, env)?;
                    for (i, name) in names.iter().enumerate() {
                        let part = if *fields { self.member(&v, name, x.at)? } else { self.index(&v, &n(i as f64), x.at)? };
                        self.assign(env, name.clone(), part);
                    }
                }
                S::Set(target, op, x) => self.set(target, *op, x, env)?,
                S::Do(x) => {
                    self.eval(x, env)?;
                }
                S::Return(x) => {
                    return Ok(Flow::Out(match x {
                        Some(x) => self.eval(x, env)?,
                        None => V::Nil,
                    }));
                }
                S::Range { var, from, to, closed, step, body } => {
                    let (a, b) = (self.eval(from, env)?, self.eval(to, env)?);
                    let (a, b) = (self.plain(&a, from.at)?, self.plain(&b, to.at)?);
                    let step = match step {
                        Some(x) => {
                            let v = self.eval(x, env)?;
                            self.plain(&v, x.at)?
                        }
                        None => 1.,
                    };
                    if step <= 0. {
                        return self.err(to.at, "The step must be above 0");
                    }
                    let mut i = a;
                    while i < b || (*closed && i <= b) {
                        self.burn(to.at)?;
                        let inner = env.child();
                        inner.put(var.clone(), n(i));
                        if let Flow::Out(v) = self.exec(body, &inner)? {
                            return Ok(Flow::Out(v));
                        }
                        i += step;
                    }
                }
                S::Each(var, list, body) => {
                    let items = match self.eval(list, env)? {
                        V::List(items) => items.to_vec(),
                        V::Vec(items) => items.iter().map(|v| V::N(*v)).collect(),
                        other => return self.err(list.at, format!("Expected a list, not {}", kind(&other))),
                    };
                    for item in items {
                        self.burn(list.at)?;
                        let inner = env.child();
                        inner.put(var.clone(), item);
                        if let Flow::Out(v) = self.exec(body, &inner)? {
                            return Ok(Flow::Out(v));
                        }
                    }
                }
                S::If(cond, a, b) => {
                    let v = self.eval(cond, env)?;
                    if let Some(yes) = self.truth(&v) {
                        if let Flow::Out(v) = self.exec(if yes { a } else { b }, &env.child())? {
                            return Ok(Flow::Out(v));
                        }
                        continue;
                    }
                    let yes = self.num(&v, cond.at)?;
                    // Both sides run; each point keeps the one it chose.
                    let ends = leaves(a) || leaves(b);
                    let rest = &code[k + 1..];
                    let mut sides = Vec::new();
                    for side in [a, b] {
                        self.logs.push(vec![]);
                        let mut flow = self.exec(side, &env.child())?;
                        if ends && matches!(flow, Flow::Go) {
                            flow = self.exec(rest, env)?;
                        }
                        let log = self.logs.pop().unwrap_or_default();
                        let changed: Changes = log.iter().map(|(e, n, _)| (e.clone(), n.clone(), e.get(n).unwrap_or(V::Nil))).collect();
                        for (e, name, old) in log {
                            e.put(name, old);
                        }
                        sides.push((flow, changed));
                    }
                    let (flow_b, set_b) = sides.pop().expect("two sides");
                    let (flow_a, set_a) = sides.pop().expect("two sides");
                    if ends {
                        return match (flow_a, flow_b) {
                            (Flow::Out(a), Flow::Out(b)) => Ok(Flow::Out(self.choose(yes, &a, &b, cond.at)?)),
                            _ => self.err(cond.at, "When one side of this if returns, the function must return on the other too"),
                        };
                    }
                    let find = |set: &Changes, e: &Env, n: &Rc<str>| {
                        set.iter().find(|(q, m, _)| Rc::ptr_eq(&q.0, &e.0) && m == n).map(|(.., v)| v.clone())
                    };
                    for (e, name, va) in &set_a {
                        let vb = find(&set_b, e, name).or_else(|| e.get(name)).unwrap_or(V::Nil);
                        let v = self.choose(yes, va, &vb, cond.at)?;
                        self.assign(e, name.clone(), v);
                    }
                    for (e, name, vb) in &set_b {
                        if find(&set_a, e, name).is_none() {
                            let va = e.get(name).unwrap_or(V::Nil);
                            let v = self.choose(yes, &va, vb, cond.at)?;
                            self.assign(e, name.clone(), v);
                        }
                    }
                }
            }
        }
        Ok(Flow::Go)
    }
    /// The value of `name = x`, where the layer may hold another for it.
    fn named(&mut self, name: &Rc<str>, x: &X, env: &Env) -> Result<V> {
        if self.in_library == 0 && matches!(x.e, E::Num(_) | E::Str(_) | E::Neg(_)) && self.knobs.iter().any(|(n, _)| **n == **name) {
            let moving = self.inputs.moving.iter().any(|m| **m == **name);
            if let Some(knob) = self.inputs.knobs.get(&**name) {
                self.uses_time |= moving;
                return Ok(knob_value(knob, moving));
            }
        }
        self.eval(x, env)
    }
    fn set(&mut self, target: &X, op: Option<&'static str>, x: &X, env: &Env) -> Result<()> {
        let mut value = match (&target.e, op) {
            (E::Var(name), None) if env.owner(name).is_none() => self.named(name, x, env)?,
            _ => self.eval(x, env)?,
        };
        if let Some(op) = op {
            let old = self.eval(target, env)?;
            value = self.binary(op, &old, &value, target.at)?;
        }
        match &target.e {
            E::Var(name) => {
                // The ready-made names can be taken for the code's own use.
                let owner = env.owner(name).filter(|e| e.0.parent.is_some()).unwrap_or_else(|| env.clone());
                self.assign(&owner, name.clone(), value);
            }
            E::Member(of, field) => {
                let old = self.eval(of, env)?;
                let next = match &old {
                    V::Rec(r) => {
                        let mut r = r.to_vec();
                        match r.iter_mut().find(|(k, _)| k == field) {
                            Some(slot) => slot.1 = value,
                            None => r.push((field.clone(), value)),
                        }
                        V::Rec(Rc::new(r))
                    }
                    V::Vec(v) => {
                        let mut v = v.to_vec();
                        let parts = self.nums(&value, target.at)?;
                        if parts.is_empty() {
                            return self.err(target.at, "Nothing to set it to: this list is empty");
                        }
                        for (i, ch) in field.chars().enumerate() {
                            let k = "xyzw".find(ch).or_else(|| "rgba".find(ch)).filter(|k| *k < v.len());
                            let Some(k) = k else { return self.err(target.at, format!("No {field} here")) };
                            v[k] = parts[i.min(parts.len() - 1)];
                        }
                        V::Vec(v.into())
                    }
                    // `road.at = [0, 1, 0]`: as if it were among its options.
                    V::Shape(k) if self.tapes.is_empty() && (["at", "rot", "size", "hide"].contains(&&**field) || material::field(field).is_some_and(|_| !matches!(value, V::Fn(_)))) => {
                        return self.dress(*k..*k + 1, vec![(field.clone(), value)], target.at);
                    }
                    V::Shape(_) => return self.err(target.at, format!("Give {field} among the shape's options: shape({{{field}: …}})")),
                    other => return self.err(target.at, format!("Cannot set {field} on {}", kind(other))),
                };
                self.put_back(of, next, env)?;
            }
            E::Index(of, k) => {
                let old = self.eval(of, env)?;
                let k = self.eval(k, env)?;
                let k = self.plain(&k, target.at)?.max(0.) as usize;
                let next = match &old {
                    V::Vec(v) if k < v.len() => {
                        let mut v = v.to_vec();
                        v[k] = self.num(&value, target.at)?;
                        V::Vec(v.into())
                    }
                    V::List(v) if k <= v.len() => {
                        let mut v = v.to_vec();
                        if k == v.len() { v.push(value) } else { v[k] = value }
                        V::List(Rc::new(v))
                    }
                    _ => return self.err(target.at, "Index out of range"),
                };
                self.put_back(of, next, env)?;
            }
            _ => return self.err(target.at, "Only a name can be set"),
        }
        Ok(())
    }
    fn put_back(&mut self, of: &X, v: V, env: &Env) -> Result<()> {
        let E::Var(name) = &of.e else { return self.err(of.at, "Set the whole value instead") };
        let owner = env.owner(name).unwrap_or_else(|| env.clone());
        self.assign(&owner, name.clone(), v);
        Ok(())
    }

    // Expressions.
    fn eval(&mut self, x: &X, env: &Env) -> Result<V> {
        self.burn(x.at)?;
        match &x.e {
            E::Num(v) => Ok(n(*v)),
            E::Str(s) => Ok(match color(s) {
                Some(rgb) => V::Vec(rgb.map(|v| c(f64::from(v))).into()),
                None => V::Str(s.clone()),
            }),
            E::Var(name) => self.var(name, env, x.at),
            E::Neg(a) => {
                let a = self.eval(a, env)?;
                self.each(&a, x.at, &mut |s, a| s.un(Op::Neg, a, x.at))
            }
            E::Not(a) => {
                let a = self.eval(a, env)?;
                match self.truth(&a) {
                    Some(b) => Ok(n(f64::from(!b))),
                    None => {
                        let a = self.num(&a, x.at)?;
                        Ok(V::N(self.bin(Op::Eq, a, c(0.), x.at)?))
                    }
                }
            }
            E::Bin(op @ ("&&" | "||" | "??"), a, b) => {
                let a = self.eval(a, env)?;
                if *op == "??" {
                    return if matches!(a, V::Nil) { self.eval(b, env) } else { Ok(a) };
                }
                match (self.truth(&a), *op) {
                    (Some(false), "&&") | (Some(true), "||") => Ok(a),
                    (Some(_), _) => self.eval(b, env),
                    (None, _) => {
                        let b = self.eval(b, env)?;
                        let (a, b) = (self.num(&a, x.at)?, self.num(&b, x.at)?);
                        let yes = if *op == "&&" { self.op(Op::Select, a, b, c(0.), x.at)? } else { self.op(Op::Select, a, c(1.), b, x.at)? };
                        Ok(V::N(yes))
                    }
                }
            }
            E::Bin(op, a, b) => {
                let (a, b) = (self.eval(a, env)?, self.eval(b, env)?);
                self.binary(op, &a, &b, x.at)
            }
            E::Pick(cond, a, b) => {
                let v = self.eval(cond, env)?;
                match self.truth(&v) {
                    Some(true) => self.eval(a, env),
                    Some(false) => self.eval(b, env),
                    None => {
                        let yes = self.num(&v, cond.at)?;
                        let (a, b) = (self.eval(a, env)?, self.eval(b, env)?);
                        self.choose(yes, &a, &b, x.at)
                    }
                }
            }
            E::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (spread, item) in items {
                    let v = self.eval(item, env)?;
                    let more = match (spread, &v) {
                        (true, V::List(l)) => l.len(),
                        (true, V::Vec(l)) => l.len(),
                        _ => 0,
                    };
                    if more > 0 {
                        self.grow(out.len() + more, item.at)?;
                    }
                    match (spread, v) {
                        (true, V::List(l)) => out.extend(l.iter().cloned()),
                        (true, V::Vec(l)) => out.extend(l.iter().map(|v| V::N(*v))),
                        (_, v) => out.push(v),
                    }
                }
                if !out.is_empty() && out.iter().all(|v| matches!(v, V::N(_))) {
                    let nums = out.iter().map(|v| match v { V::N(a) => *a, _ => c(0.) }).collect::<Vec<_>>();
                    return Ok(V::Vec(nums.into()));
                }
                Ok(V::List(Rc::new(out)))
            }
            E::Record(fields) => {
                let mut out: Vec<(Rc<str>, V)> = Vec::with_capacity(fields.len());
                let mut put = |k: Rc<str>, v: V| match out.iter_mut().find(|(q, _)| *q == k) {
                    Some(slot) => slot.1 = v,
                    None => out.push((k, v)),
                };
                for (key, value) in fields {
                    let v = self.eval(value, env)?;
                    if key.is_empty() {
                        match v {
                            V::Rec(r) => r.iter().for_each(|(k, v)| put(k.clone(), v.clone())),
                            V::Nil => {}
                            other => return self.err(value.at, format!("Cannot spread {}", kind(&other))),
                        }
                    } else {
                        put(key.clone(), v);
                    }
                }
                Ok(V::Rec(Rc::new(out)))
            }
            E::Fn(f) => Ok(V::Fn(Rc::new(Closure { func: f.clone(), env: env.clone(), library: self.in_library > 0 }))),
            E::Member(of, field) => {
                if matches!(&of.e, E::Var(m) if &**m == "Math") {
                    return self.var(&field.to_lowercase(), env, x.at);
                }
                let v = self.eval(of, env)?;
                self.member(&v, field, x.at)
            }
            E::Index(of, k) => {
                let (v, k) = (self.eval(of, env)?, self.eval(k, env)?);
                self.index(&v, &k, x.at)
            }
            E::Call(f, args) => {
                // `list.map(f)` and the like.
                if let E::Member(of, name) = &f.e
                    && !matches!(&of.e, E::Var(m) if &**m == "Math")
                {
                    let v = self.eval(of, env)?;
                    if matches!(&**name, "map" | "push" | "concat" | "slice") && matches!(v, V::List(_) | V::Vec(_)) {
                        return self.list_call(v, name, args, of, env, x.at);
                    }
                    let field = self.member(&v, name, f.at)?;
                    let args = args.iter().map(|a| self.eval(a, env)).collect::<Result<Vec<_>>>()?;
                    return self.call(&field, args, x.at);
                }
                let f = self.eval(f, env)?;
                let args = args.iter().map(|a| self.eval(a, env)).collect::<Result<Vec<_>>>()?;
                self.call(&f, args, x.at)
            }
        }
    }
    fn list_call(&mut self, v: V, name: &str, args: &[X], of: &X, env: &Env, at: u32) -> Result<V> {
        let items: Vec<V> = match &v {
            V::List(l) => l.to_vec(),
            V::Vec(l) => l.iter().map(|v| V::N(*v)).collect(),
            _ => vec![],
        };
        let args = args.iter().map(|a| self.eval(a, env)).collect::<Result<Vec<_>>>()?;
        let more = match name {
            "push" => args.len(),
            "concat" => args.iter().map(|a| match a { V::List(l) => l.len(), V::Vec(l) => l.len(), _ => 1 }).sum(),
            _ => 0,
        };
        self.grow(items.len() + more, at)?;
        let listed = |out: Vec<V>| {
            if !out.is_empty() && out.iter().all(|v| matches!(v, V::N(_))) {
                V::Vec(out.iter().map(|v| match v { V::N(a) => *a, _ => c(0.) }).collect::<Vec<_>>().into())
            } else {
                V::List(Rc::new(out))
            }
        };
        match name {
            "map" => {
                let f = args.first().cloned().unwrap_or(V::Nil);
                let out = items.into_iter().enumerate().map(|(i, v)| self.call(&f, vec![v, n(i as f64)], at)).collect::<Result<Vec<_>>>()?;
                Ok(listed(out))
            }
            "push" => {
                let out = items.into_iter().chain(args).collect();
                self.put_back(of, V::List(Rc::new(out)), env)?;
                Ok(V::Nil)
            }
            "concat" => {
                let mut out = items;
                for a in args {
                    match a {
                        V::List(l) => out.extend(l.iter().cloned()),
                        V::Vec(l) => out.extend(l.iter().map(|v| V::N(*v))),
                        v => out.push(v),
                    }
                }
                Ok(listed(out))
            }
            _ => {
                let from = args.first().map_or(Ok(0.), |v| self.plain(v, at))?.max(0.) as usize;
                let to = args.get(1).map_or(Ok(items.len() as f64), |v| self.plain(v, at))?.max(0.) as usize;
                Ok(listed(items.into_iter().take(to).skip(from).collect()))
            }
        }
    }
    fn var(&mut self, name: &str, env: &Env, at: u32) -> Result<V> {
        // A control that moves is read at the step's own time inside `sim`.
        if let Some((buffer, names)) = &self.stepping
            && let Some(k) = names.iter().position(|q| q == name)
        {
            let (buffer, wide) = (*buffer, matches!(self.inputs.knobs.get(name), Some(Knob::Color(_))));
            let mut out = Vec::new();
            for j in 0..if wide { 3 } else { 1 } {
                out.push(self.read(buffer, c((1 + k * 3 + j) as f64), at)?);
            }
            return Ok(if wide { V::Vec(out.into()) } else { V::N(out[0]) });
        }
        if let Some(v) = env.get(name) {
            return Ok(v);
        }
        Ok(match name {
            "t" | "time" => {
                self.uses_time = true;
                if let Some((buffer, _)) = &self.stepping {
                    let buffer = *buffer;
                    V::N(self.read(buffer, c(0.), at)?)
                } else {
                    V::N(self.time)
                }
            }
            "dur" | "duration" => {
                self.uses_length = true;
                n(self.inputs.duration)
            }
            "PI" | "pi" => n(std::f64::consts::PI),
            "TAU" | "tau" => n(std::f64::consts::TAU),
            "E" => n(std::f64::consts::E),
            "true" => n(1.),
            "false" => n(0.),
            "null" | "undefined" => V::Nil,
            "random" => return self.err(at, "random() would change every frame; use rnd(i)"),
            _ => match BUILT.iter().find(|b| **b == name) {
                Some(b) => V::Built(b),
                None => {
                    let known: Vec<String> = names(env).into_iter().chain(BUILT.iter().map(|b| (*b).to_owned())).collect();
                    let near = nearest(name, known.iter().map(String::as_str));
                    return self.err(at, match near {
                        Some(near) => format!("Unknown name {name}; did you mean {near}?"),
                        None => format!("Unknown name {name}"),
                    });
                }
            },
        })
    }
    fn member(&mut self, v: &V, field: &str, at: u32) -> Result<V> {
        match v {
            V::Rec(r) => Ok(r.iter().find(|(k, _)| &**k == field).map_or(V::Nil, |(_, v)| v.clone())),
            V::Vec(a) if field == "length" => Ok(n(a.len() as f64)),
            V::List(a) if field == "length" => Ok(n(a.len() as f64)),
            V::Vec(_) | V::N(_) | V::Str(_) => {
                let a = self.nums(v, at)?;
                let mut out = Vec::new();
                for ch in field.chars() {
                    let k = "xyzw".find(ch).or_else(|| "rgba".find(ch)).or_else(|| "uv".find(ch));
                    match k.filter(|k| *k < a.len()) {
                        Some(k) => out.push(a[k]),
                        None => return self.err(at, format!("No .{field} on {} numbers", a.len())),
                    }
                }
                Ok(if out.len() == 1 { V::N(out[0]) } else { V::Vec(out.into()) })
            }
            other => self.err(at, format!("No .{field} on {}", kind(other))),
        }
    }
    fn index(&mut self, v: &V, k: &V, at: u32) -> Result<V> {
        if let (V::Rec(_), V::Str(s)) = (v, k) {
            return self.member(v, &s.clone(), at);
        }
        let k = self.num(k, at)?;
        let len = match v {
            V::Vec(a) => a.len(),
            V::List(a) => a.len(),
            other => return self.err(at, format!("Cannot index {}", kind(other))),
        };
        if let Num::C(k, _) = k {
            let i = k.round();
            if i < 0. || i >= len as f64 {
                return self.err(at, format!("Index {i} is outside this list of {len}"));
            }
            return Ok(match v {
                V::Vec(a) => V::N(a[i as usize]),
                V::List(a) => a[i as usize].clone(),
                _ => V::Nil,
            });
        }
        // A different place for each point: read from a table when it is plain.
        let rows: Vec<Vec<Num>> = match v {
            V::Vec(a) => a.iter().map(|v| vec![*v]).collect(),
            V::List(a) => a.iter().map(|v| self.nums(v, at)).collect::<Result<_>>()?,
            _ => vec![],
        };
        let Some(width) = rows.first().map(Vec::len) else {
            return self.err(at, "Nothing to pick from: this list is empty");
        };
        if rows.iter().any(|r| r.len() != width) {
            return self.err(at, "Items picked per point must have the same size");
        }
        let mut out = Vec::new();
        if rows.iter().flatten().all(|v| matches!(v, Num::C(_, false))) {
            let data = rows.iter().flatten().map(|v| match v { Num::C(v, _) => *v as f32, _ => 0. }).collect();
            let buffer = self.buffer(data);
            let row = self.un(Op::Floor, k, at)?;
            for j in 0..width {
                let i = self.bin(Op::Mul, row, c(width as f64), at)?;
                let i = self.bin(Op::Add, i, c(j as f64), at)?;
                out.push(self.read(buffer, i, at)?);
            }
        } else {
            for j in 0..width {
                let mut v = rows[0][j];
                for (i, r) in rows.iter().enumerate().skip(1) {
                    let past = self.bin(Op::Le, c(i as f64), k, at)?;
                    v = self.op(Op::Select, past, r[j], v, at)?;
                }
                out.push(v);
            }
        }
        Ok(if matches!(v, V::Vec(_)) { V::N(out[0]) } else { V::Vec(out.into()) })
    }
    fn binary(&mut self, op: &str, a: &V, b: &V, at: u32) -> Result<V> {
        if let (V::Str(a), V::Str(b)) = (a, b) {
            return match op {
                "==" => Ok(n(f64::from(a == b))),
                "!=" => Ok(n(f64::from(a != b))),
                _ => self.err(at, "Text has no arithmetic"),
            };
        }
        if matches!(op, "==" | "!=") && (matches!(a, V::Nil) || matches!(b, V::Nil)) {
            let same = matches!((a, b), (V::Nil, V::Nil));
            return Ok(n(f64::from(same == (op == "=="))));
        }
        let (op, swap, not) = match op {
            "+" => (Op::Add, false, false),
            "-" => (Op::Sub, false, false),
            "*" => (Op::Mul, false, false),
            "/" => (Op::Div, false, false),
            "%" => (Op::Mod, false, false),
            "**" => (Op::Pow, false, false),
            "<" => (Op::Lt, false, false),
            "<=" => (Op::Le, false, false),
            ">" => (Op::Lt, true, false),
            ">=" => (Op::Le, true, false),
            "==" => (Op::Eq, false, false),
            _ => (Op::Eq, false, true),
        };
        self.zip(a, b, at, &mut |s, a, b| {
            let v = if swap { s.bin(op, b, a, at)? } else { s.bin(op, a, b, at)? };
            if not { s.bin(Op::Eq, v, c(0.), at) } else { Ok(v) }
        })
    }
    fn call(&mut self, f: &V, args: Vec<V>, at: u32) -> Result<V> {
        self.burn(at)?;
        match f {
            V::Fn(f) => {
                self.depth += 1;
                if self.depth > 60 {
                    return self.err(at, "Functions call each other too deeply");
                }
                let env = f.env.child();
                if f.library {
                    self.in_library += 1;
                }
                // Options every shape has, given to a ready-made one.
                let (first, mut common) = (self.shapes.len(), vec![]);
                let mut args = args.into_iter();
                for p in &f.func.params {
                    let arg = args.next().unwrap_or(V::Nil);
                    match p {
                        Param::Name(name, default) => {
                            let v = match (arg, default) {
                                (V::Nil, Some(d)) => self.eval(d, &env)?,
                                (v, _) => v,
                            };
                            env.put(name.clone(), v);
                        }
                        Param::Fields(fields) => {
                            if let V::Rec(r) = &arg
                                && f.library
                            {
                                // A misspelt option of a ready-made shape is an error, not silence.
                                let known: Vec<&str> = fields.iter().map(|(k, ..)| &**k).collect();
                                for (k, v) in r.iter().filter(|(k, _)| !known.contains(&&**k)) {
                                    if self.tapes.is_empty() && (["hide", "at", "rot", "size"].contains(&&**k) || material::field(k).is_some_and(|_| !matches!(v, V::Fn(_)))) {
                                        common.push((k.clone(), v.clone()));
                                        continue;
                                    }
                                    self.in_library -= 1;
                                    return self.err(at, format!("Unknown option {k}; use {}, at, rot, size, hide", known.join(", ")));
                                }
                            }
                            for (key, name, default) in fields {
                                let given = if matches!(arg, V::Nil) { V::Nil } else { self.member(&arg, key, at)? };
                                let v = match (given, default) {
                                    (V::Nil, Some(d)) => self.eval(d, &env)?,
                                    (v, _) => v,
                                };
                                env.put(name.clone(), v);
                            }
                        }
                    }
                }
                let mut flow = self.exec(&f.func.body, &env);
                if !common.is_empty() && flow.is_ok()
                    && let Err(e) = self.dress(first..self.shapes.len(), common, at)
                {
                    flow = Err(e);
                }
                self.depth -= 1;
                if f.library {
                    self.in_library -= 1;
                }
                Ok(match flow.map_err(|e| if f.library && self.in_library == 0 { Error::at(self.src, at, e.0) } else { e })? {
                    Flow::Out(v) => v,
                    Flow::Go => V::Nil,
                })
            }
            V::Built(name) => self.built(name, args, at),
            V::Sim(sim) => {
                let i = args.first().map_or(Ok(c(0.)), |v| self.num(v, at))?;
                self.sim_item(sim, i, at)
            }
            V::Nil => self.err(at, "This is not a function"),
            other => self.err(at, format!("{} cannot be called", kind(other))),
        }
    }

    // Tracing.
    /// Trace `body` for every item of `dims` and run it.
    fn kernel(&mut self, dims: [usize; 3], at: u32, body: &mut dyn FnMut(&mut Self, [Num; 3]) -> Result<Vec<Num>>) -> Result<Vec<f32>> {
        let program = self.trace(at, body)?;
        self.launch(&program, dims, at)
    }
    fn launch(&mut self, program: &crate::tape::Program, dims: [usize; 3], at: u32) -> Result<Vec<f32>> {
        let items = dims.iter().product::<usize>();
        self.points = self.points.saturating_add(items.saturating_mul(program.work()));
        if self.inputs.until.is_some_and(|until| std::time::Instant::now() > until) {
            return self.err(at, "This takes too long to work out; lower n, or give a sim fewer items or a longer dt");
        }
        if self.points > 60_000_000_000 {
            return self.err(at, "This is too much work for a frame; lower n");
        }
        Ok(program.run(dims, &self.buffers))
    }
    fn trace(&mut self, at: u32, body: &mut dyn FnMut(&mut Self, [Num; 3]) -> Result<Vec<Num>>) -> Result<crate::tape::Program> {
        if !self.tapes.is_empty() {
            return self.err(at, "Shapes cannot be made inside a function of a shape; make them first");
        }
        self.tapes.push(Tape::default());
        let result = (|| {
            let tape = &mut self.tapes[0];
            let axes = [0, 1, 2].map(|k| Num::R(1, tape.push(Op::In, k, 0, 0)));
            let out = body(self, axes)?;
            out.into_iter().map(|v| self.lower(v, at)).collect::<Result<Vec<_>>>()
        })();
        let tape = self.tapes.pop().expect("the tape just pushed");
        self.tapes.clear();
        Ok(tape.finish(&result?).0)
    }
    /// Trace `body` for the renderer to run on `count` numbers of its own.
    /// `None` when it cannot, as when the code reads a simulation.
    fn exact(&mut self, count: usize, at: u32, body: &mut dyn FnMut(&mut Self, &[Num]) -> Result<Vec<Num>>) -> Result<Option<Flat>> {
        self.unroll = true;
        let program = self.trace(at, &mut |s, _| {
            let tape = &mut s.tapes[0];
            let given: Vec<Num> = (0..count).map(|k| Num::R(1, tape.push(Op::In, k as u32, 0, 0))).collect();
            body(s, &given)
        });
        self.unroll = false;
        Ok(program?.flat())
    }
    fn sum(&mut self, args: &[V], reduce: Reduce, at: u32) -> Result<V> {
        let count = self.count_of(args.first().unwrap_or(&V::Nil), at, 1_000_000)?;
        let f = args.get(1).cloned().unwrap_or(V::Nil);
        if self.tapes.is_empty() || count <= 4 || self.unroll && count <= 64 {
            let mut out: Option<V> = None;
            for i in 0..count {
                let v = self.call(&f, vec![n(i as f64)], at)?;
                out = Some(match out {
                    None => v,
                    Some(a) => {
                        let op = match reduce { Reduce::Sum => Op::Add, Reduce::Min => Op::Min, Reduce::Max => Op::Max };
                        self.zip(&a, &v, at, &mut |s, a, b| s.bin(op, a, b, at))?
                    }
                });
            }
            return Ok(out.unwrap_or_else(|| n(0.)));
        }
        self.tapes.push(Tape::default());
        let depth = self.tapes.len() as u32;
        let i = Num::R(depth, self.tapes.last_mut().expect("a tape").push(Op::In, 0, 0, 0));
        let v = self.call(&f, vec![V::N(i)], at)?;
        let nums = self.nums(&v, at)?;
        let outputs = nums.iter().map(|v| self.lower(*v, at)).collect::<Result<Vec<_>>>()?;
        let tape = self.tapes.pop().expect("the loop's tape");
        let (body, captures) = tape.finish(&outputs);
        let outer = self.tapes.last_mut().expect("the enclosing tape");
        outer.loops.push(Loop { count, reduce, body, captures });
        let id = (outer.loops.len() - 1) as u32;
        let out: Vec<Num> = (0..outputs.len()).map(|k| Num::R(depth - 1, outer.push(Op::Loop, id, k as u32, 0))).collect();
        Ok(if out.len() == 1 { V::N(out[0]) } else { V::Vec(out.into()) })
    }

    // Built-in functions.
    fn noise(&mut self, op: Op, p: &V, at: u32) -> Result<Num> {
        let p = self.nums(p, at)?;
        let get = |k: usize| p.get(k).copied().unwrap_or(c(0.37 * k as f64));
        self.op(op, get(0), get(1), get(2), at)
    }
    fn built(&mut self, name: &'static str, args: Vec<V>, at: u32) -> Result<V> {
        let arg = |k: usize| args.get(k).cloned().unwrap_or(V::Nil);
        let simple = match name {
            "sin" => Some(Op::Sin),
            "cos" => Some(Op::Cos),
            "tan" => Some(Op::Tan),
            "asin" => Some(Op::Asin),
            "acos" => Some(Op::Acos),
            "exp" => Some(Op::Exp),
            "log" => Some(Op::Log),
            "sqrt" => Some(Op::Sqrt),
            "abs" => Some(Op::Abs),
            "floor" => Some(Op::Floor),
            "ceil" => Some(Op::Ceil),
            "round" => Some(Op::Round),
            "fract" => Some(Op::Fract),
            "sign" => Some(Op::Sign),
            _ => None,
        };
        if let Some(op) = simple {
            return self.each(&arg(0), at, &mut |s, a| s.un(op, a, at));
        }
        match name {
            "atan" if args.len() < 2 => self.each(&arg(0), at, &mut |s, a| s.bin(Op::Atan2, a, c(1.), at)),
            "atan" | "atan2" => self.zip(&arg(0), &arg(1), at, &mut |s, a, b| s.bin(Op::Atan2, a, b, at)),
            "pow" => self.zip(&arg(0), &arg(1), at, &mut |s, a, b| s.bin(Op::Pow, a, b, at)),
            "mod" => self.zip(&arg(0), &arg(1), at, &mut |s, a, b| s.bin(Op::Mod, a, b, at)),
            "sum" => self.sum(&args, Reduce::Sum, at),
            "min" | "max" => {
                let (op, reduce) = if name == "min" { (Op::Min, Reduce::Min) } else { (Op::Max, Reduce::Max) };
                if matches!(arg(1), V::Fn(_)) {
                    return self.sum(&args, reduce, at);
                }
                if args.is_empty() {
                    return self.err(at, format!("{name} needs numbers to choose from"));
                }
                if args.len() == 1 {
                    let all = self.nums(&arg(0), at)?;
                    let Some((first, rest)) = all.split_first() else {
                        return self.err(at, format!("{name} of an empty list"));
                    };
                    let mut out = *first;
                    for v in rest {
                        out = self.bin(op, out, *v, at)?;
                    }
                    return Ok(V::N(out));
                }
                let mut out = arg(0);
                for v in &args[1..] {
                    out = self.zip(&out, v, at, &mut |s, a, b| s.bin(op, a, b, at))?;
                }
                Ok(out)
            }
            "clamp" => {
                let (lo, hi) = if args.len() < 3 { (n(0.), n(1.)) } else { (arg(1), arg(2)) };
                let v = self.zip(&arg(0), &lo, at, &mut |s, a, b| s.bin(Op::Max, a, b, at))?;
                self.zip(&v, &hi, at, &mut |s, a, b| s.bin(Op::Min, a, b, at))
            }
            "mix" | "lerp" => {
                let d = self.zip(&arg(1), &arg(0), at, &mut |s, a, b| s.bin(Op::Sub, a, b, at))?;
                let d = self.zip(&d, &arg(2), at, &mut |s, a, b| s.bin(Op::Mul, a, b, at))?;
                self.zip(&arg(0), &d, at, &mut |s, a, b| s.bin(Op::Add, a, b, at))
            }
            "step" => self.zip(&arg(0), &arg(1), at, &mut |s, a, b| s.bin(Op::Le, a, b, at)),
            "smoothstep" => {
                let (a, b) = (self.num(&arg(0), at)?, self.num(&arg(1), at)?);
                let span = self.bin(Op::Sub, b, a, at)?;
                self.each(&arg(2), at, &mut |s, x| {
                    let d = s.bin(Op::Sub, x, a, at)?;
                    let v = s.bin(Op::Div, d, span, at)?;
                    let v = s.bin(Op::Max, v, c(0.), at)?;
                    let v = s.bin(Op::Min, v, c(1.), at)?;
                    let sq = s.bin(Op::Mul, v, v, at)?;
                    let k = s.bin(Op::Mul, v, c(2.), at)?;
                    let k = s.bin(Op::Sub, c(3.), k, at)?;
                    s.bin(Op::Mul, sq, k, at)
                })
            }
            "length" => {
                let a = self.nums(&arg(0), at)?;
                Ok(V::N(self.length(&a, at)?))
            }
            "distance" => {
                let d = self.zip(&arg(0), &arg(1), at, &mut |s, a, b| s.bin(Op::Sub, a, b, at))?;
                let d = self.nums(&d, at)?;
                Ok(V::N(self.length(&d, at)?))
            }
            "normalize" => {
                let a = self.nums(&arg(0), at)?;
                let l = self.length(&a, at)?;
                self.each(&arg(0), at, &mut |s, a| s.bin(Op::Div, a, l, at))
            }
            "dot" => {
                let (a, b) = (self.nums(&arg(0), at)?, self.nums(&arg(1), at)?);
                Ok(V::N(self.dot(&a, &b, at)?))
            }
            "cross" => {
                let (a, b) = (self.triple(&arg(0), at)?, self.triple(&arg(1), at)?);
                let mut out = vec![];
                for (i, j) in [(1, 2), (2, 0), (0, 1)] {
                    let (x, y) = (self.bin(Op::Mul, a[i], b[j], at)?, self.bin(Op::Mul, a[j], b[i], at)?);
                    out.push(self.bin(Op::Sub, x, y, at)?);
                }
                Ok(V::Vec(out.into()))
            }
            "reflect" => {
                let (a, b) = (self.nums(&arg(0), at)?, self.nums(&arg(1), at)?);
                let d = self.dot(&a, &b, at)?;
                let d = self.bin(Op::Mul, d, c(2.), at)?;
                self.zip(&arg(0), &arg(1), at, &mut |s, a, b| {
                    let k = s.bin(Op::Mul, d, b, at)?;
                    s.bin(Op::Sub, a, k, at)
                })
            }
            "vec2" | "vec3" | "vec4" => {
                let want = name.as_bytes()[3] as usize - 48;
                let mut out = vec![];
                for a in &args {
                    out.extend(self.nums(a, at)?);
                }
                if out.len() == 1 {
                    out = vec![out[0]; want];
                }
                if out.len() != want {
                    return self.err(at, format!("{name} takes {want} numbers"));
                }
                Ok(V::Vec(out.into()))
            }
            "noise" => Ok(V::N(self.noise(Op::Noise, &arg(0), at)?)),
            "cell" => Ok(V::N(self.noise(Op::Cell, &arg(0), at)?)),
            "fbm" => {
                let octaves = if args.len() > 1 { self.count_of(&arg(1), at, 12)?.max(1) } else { 5 };
                let (mut p, mut out, mut size, mut total) = (self.triple(&arg(0), at)?, c(0.), 1., 0.);
                for _ in 0..octaves {
                    let v = self.op(Op::Noise, p[0], p[1], p[2], at)?;
                    let v = self.bin(Op::Mul, v, c(size), at)?;
                    out = self.bin(Op::Add, out, v, at)?;
                    total += size;
                    size *= 0.5;
                    for (k, p) in p.iter_mut().enumerate() {
                        let v = self.bin(Op::Mul, *p, c(2.03), at)?;
                        *p = self.bin(Op::Add, v, c([17.1, 31.7, 11.3][k]), at)?;
                    }
                }
                Ok(V::N(self.bin(Op::Div, out, c(total * 0.75), at)?))
            }
            "curl" => {
                // A flow that never piles up: the curl of three noises.
                let p = self.triple(&arg(0), at)?;
                let e = 0.08;
                let slope = |s: &mut Self, field: usize, axis: usize| -> Result<Num> {
                    let mut v = [c(0.); 2];
                    for (v, side) in v.iter_mut().zip([e, -e]) {
                        let mut q = p;
                        for (k, q) in q.iter_mut().enumerate() {
                            let o = [[0., 0., 0.], [31.4, 17.7, 5.3], [71.9, 3.1, 43.5]][field][k] + if k == axis { side } else { 0. };
                            *q = s.bin(Op::Add, *q, c(o), at)?;
                        }
                        *v = s.op(Op::Noise, q[0], q[1], q[2], at)?;
                    }
                    let d = s.bin(Op::Sub, v[0], v[1], at)?;
                    s.bin(Op::Mul, d, c(0.5 / e), at)
                };
                let mut out = vec![];
                for (a, b) in [((2, 1), (1, 2)), ((0, 2), (2, 0)), ((1, 0), (0, 1))] {
                    let (x, y) = (slope(self, a.0, a.1)?, slope(self, b.0, b.1)?);
                    out.push(self.bin(Op::Sub, x, y, at)?);
                }
                Ok(V::Vec(out.into()))
            }
            "rnd" | "hash" => {
                let a = self.nums(&arg(0), at)?;
                let mut out = if args.len() > 1 { self.num(&arg(1), at)? } else { c(0.) };
                for v in a {
                    out = self.bin(Op::Hash, v, out, at)?;
                }
                Ok(V::N(out))
            }
            "rnd3" => {
                let (a, k) = (self.num(&arg(0), at)?, if args.len() > 1 { self.num(&arg(1), at)? } else { c(0.) });
                let mut out = vec![];
                for j in 0..3 {
                    let k = self.bin(Op::Add, k, c(101. + f64::from(j)), at)?;
                    out.push(self.bin(Op::Hash, a, k, at)?);
                }
                Ok(V::Vec(out.into()))
            }
            "rot2" | "rotX" | "rotY" | "rotZ" => {
                let mut p = self.nums(&arg(0), at)?;
                let a = self.num(&arg(1), at)?;
                let (i, j) = match name { "rotX" => (1, 2), "rotY" => (2, 0), _ => (0, 1) };
                if p.len() <= i.max(j) {
                    return self.err(at, format!("{name} takes a point and an angle"));
                }
                let (s, k) = (self.un(Op::Sin, a, at)?, self.un(Op::Cos, a, at)?);
                let (x, y) = (p[i], p[j]);
                let (xk, ys) = (self.bin(Op::Mul, x, k, at)?, self.bin(Op::Mul, y, s, at)?);
                let (xs, yk) = (self.bin(Op::Mul, x, s, at)?, self.bin(Op::Mul, y, k, at)?);
                p[i] = self.bin(Op::Sub, xk, ys, at)?;
                p[j] = self.bin(Op::Add, xs, yk, at)?;
                Ok(V::Vec(p.into()))
            }
            "smin" | "smax" => {
                let sign = if name == "smin" { 1. } else { -1. };
                let k = if args.len() > 2 { self.num(&arg(2), at)? } else { c(0.1) };
                self.zip(&arg(0), &arg(1), at, &mut |s, a, b| {
                    let (a, b) = (s.bin(Op::Mul, a, c(sign), at)?, s.bin(Op::Mul, b, c(sign), at)?);
                    let d = s.bin(Op::Sub, a, b, at)?;
                    let d = s.un(Op::Abs, d, at)?;
                    let h = s.bin(Op::Sub, k, d, at)?;
                    let h = s.bin(Op::Max, h, c(0.), at)?;
                    let h2 = s.bin(Op::Mul, h, h, at)?;
                    let k4 = s.bin(Op::Mul, k, c(4.), at)?;
                    let pull = s.bin(Op::Div, h2, k4, at)?;
                    let m = s.bin(Op::Min, a, b, at)?;
                    let m = s.bin(Op::Sub, m, pull, at)?;
                    s.bin(Op::Mul, m, c(sign), at)
                })
            }
            "sdBox" => {
                let (p, b) = (self.triple(&arg(0), at)?, self.triple(&arg(1), at)?);
                let r = if args.len() > 2 { self.num(&arg(2), at)? } else { c(0.) };
                let (mut far, mut out) = (c(-1e9), vec![]);
                for (p, b) in p.into_iter().zip(b) {
                    let half = self.bin(Op::Mul, b, c(0.5), at)?;
                    let half = self.bin(Op::Sub, half, r, at)?;
                    let q = self.un(Op::Abs, p, at)?;
                    let q = self.bin(Op::Sub, q, half, at)?;
                    far = self.bin(Op::Max, far, q, at)?;
                    out.push(self.bin(Op::Max, q, c(0.), at)?);
                }
                let l = self.length(&out, at)?;
                let inner = self.bin(Op::Min, far, c(0.), at)?;
                let d = self.bin(Op::Add, l, inner, at)?;
                Ok(V::N(self.bin(Op::Sub, d, r, at)?))
            }
            "sdTorus" => {
                let p = self.triple(&arg(0), at)?;
                let (big, small) = (self.num(&arg(1), at)?, self.num(&arg(2), at)?);
                let l = self.length(&[p[0], p[2]], at)?;
                let q = self.bin(Op::Sub, l, big, at)?;
                let d = self.length(&[q, p[1]], at)?;
                Ok(V::N(self.bin(Op::Sub, d, small, at)?))
            }
            "sdCapsule" => {
                let pa = self.zip(&arg(0), &arg(1), at, &mut |s, a, b| s.bin(Op::Sub, a, b, at))?;
                let ba = self.zip(&arg(2), &arg(1), at, &mut |s, a, b| s.bin(Op::Sub, a, b, at))?;
                let (pa, ba) = (self.nums(&pa, at)?, self.nums(&ba, at)?);
                let (x, y) = (self.dot(&pa, &ba, at)?, self.dot(&ba, &ba, at)?);
                let h = self.bin(Op::Div, x, y, at)?;
                let h = self.bin(Op::Max, h, c(0.), at)?;
                let h = self.bin(Op::Min, h, c(1.), at)?;
                let mut q = vec![];
                for (p, b) in pa.into_iter().zip(ba) {
                    let k = self.bin(Op::Mul, b, h, at)?;
                    q.push(self.bin(Op::Sub, p, k, at)?);
                }
                let d = self.length(&q, at)?;
                let r = self.num(&arg(3), at)?;
                Ok(V::N(self.bin(Op::Sub, d, r, at)?))
            }
            "hsv" => {
                let (h, s1, v) = if args.len() == 1 {
                    let a = self.triple(&arg(0), at)?;
                    (a[0], a[1], a[2])
                } else {
                    (self.num(&arg(0), at)?, self.num(&arg(1), at)?, self.num(&arg(2), at)?)
                };
                let mut out = vec![];
                for shift in [0., 2. / 3., 1. / 3.] {
                    let x = self.bin(Op::Add, h, c(shift), at)?;
                    let x = self.un(Op::Fract, x, at)?;
                    let x = self.bin(Op::Mul, x, c(6.), at)?;
                    let x = self.bin(Op::Sub, x, c(3.), at)?;
                    let x = self.un(Op::Abs, x, at)?;
                    let x = self.bin(Op::Sub, x, c(1.), at)?;
                    let x = self.bin(Op::Max, x, c(0.), at)?;
                    let x = self.bin(Op::Min, x, c(1.), at)?;
                    let x = self.bin(Op::Sub, x, c(1.), at)?;
                    let x = self.bin(Op::Mul, x, s1, at)?;
                    let x = self.bin(Op::Add, x, c(1.), at)?;
                    out.push(self.bin(Op::Mul, x, v, at)?);
                }
                Ok(V::Vec(out.into()))
            }
            "degrees" | "radians" => {
                let k = if name == "degrees" { 180. / std::f64::consts::PI } else { std::f64::consts::PI / 180. };
                self.each(&arg(0), at, &mut |s, a| s.bin(Op::Mul, a, c(k), at))
            }
            "range" => {
                let count = self.count_of(&arg(0), at, 100_000)?;
                if let f @ V::Fn(_) = arg(1) {
                    let out = (0..count).map(|i| self.call(&f, vec![n(i as f64)], at)).collect::<Result<Vec<_>>>()?;
                    return Ok(V::List(Rc::new(out)));
                }
                Ok(V::Vec((0..count).map(|i| c(i as f64)).collect::<Vec<_>>().into()))
            }
            "print" => {
                let line = args.iter().map(show).collect::<Vec<_>>().join(" ");
                if self.log.len() < 20 {
                    self.log.push(line.chars().take(200).collect());
                }
                Ok(V::Nil)
            }
            "on" => self.on(&arg(0), &arg(1), at),
            "bounds" => {
                let V::Shape(s) = arg(0) else { return self.err(at, "bounds takes a shape") };
                let (lo, hi) = self.shapes[s].geo.bounds().unwrap_or_default();
                let (t, v) = (self.shapes[s].moves, |p: P3| p);
                let vec = |p: P3| V::Vec(p.map(|x| Num::C(f64::from(x), t)).into());
                Ok(V::Rec(Rc::new(vec![("min".into(), vec(v(lo))), ("max".into(), vec(v(hi)))])))
            }
            _ => self.shape(name, &args, at),
        }
    }

    fn on(&mut self, shape: &V, i: &V, at: u32) -> Result<V> {
        let V::Shape(k) = *shape else { return self.err(at, "on(shape, i) takes a shape first") };
        if self.count == 0 {
            return self.err(at, "on(shape, i) works inside lines, copies or sim");
        }
        let i = self.num(i, at)?;
        let count = self.count;
        self.strewn |= self.fine[0];
        if self.strewn && self.inputs.light && !self.whole {
            return self.err(at, "made again with whole surfaces");
        }
        // One table of places a shape and count, shared by every use.
        let name = format!("{k}/{count}");
        let buffer = match self.tables.iter().find(|(n, _)| *n == name) {
            Some((_, b)) => *b,
            None => {
                let nth = self.spreads.len();
                let faces = self.shapes[k].geo.triangles.len();
                let settled = if self.shapes[k].moves && !self.settling { self.settle()?.get(nth).cloned() } else { None };
                let spread = settled
                    .filter(|s| s.iter().all(|(t, ..)| (*t as usize) < faces))
                    .unwrap_or_else(|| Arc::new(self.shapes[k].geo.spread(count)));
                let data = self.shapes[k].geo.sampled(&spread);
                self.spreads.push(spread);
                let b = self.buffer(data);
                self.tables.push((name, b));
                b
            }
        };
        let row = self.un(Op::Floor, i, at)?;
        let row = self.bin(Op::Mul, row, c(8.), at)?;
        let mut v = [c(0.); 8];
        for (j, v) in v.iter_mut().enumerate() {
            let k = self.bin(Op::Add, row, c(j as f64), at)?;
            *v = self.read(buffer, k, at)?;
        }
        Ok(V::Rec(Rc::new(vec![
            ("p".into(), V::Vec([v[0], v[1], v[2]].into())),
            ("n".into(), V::Vec([v[3], v[4], v[5]].into())),
            ("uv".into(), V::Vec([v[6], v[7]].into())),
        ])))
    }
    /// Which triangles the samples sit on, decided once at time 0.
    fn settle(&mut self) -> Result<Vec<Arc<Vec<(u32, f32, f32)>>>> {
        if self.settled.is_none() {
            let key = hash_bytes(self.key, &self.inputs.duration.to_bits().to_le_bytes());
            let found = kept(&SETTLED, key);
            self.settled = Some(match found {
                Some(s) => s,
                None => {
                    let mut first = self.inputs.clone();
                    first.time = 0.;
                    if let Some(track) = &first.track {
                        for name in &first.moving {
                            if let Some(v) = track(name, 0.) {
                                first.knobs.insert(name.clone(), v);
                            }
                        }
                    }
                    let mut run = Run::new(self.src, &first, self.key);
                    run.settling = true;
                    run.whole = self.whole;
                    let result = ast::parse(self.src).and_then(|code| run.program(&code));
                    let spreads = std::mem::take(&mut run.spreads);
                    result?;
                    keep(&SETTLED, key, spreads.clone());
                    spreads
                }
            });
        }
        Ok(self.settled.clone().unwrap_or_default())
    }

    // Simulation.
    fn flatten(&self, v: &V, out: &mut Vec<Num>, at: u32) -> Result<Form> {
        Ok(match v {
            V::N(a) => {
                out.push(*a);
                Form::N
            }
            V::Vec(a) => {
                out.extend(a.iter());
                Form::Vec(a.len())
            }
            V::List(a) => Form::List(a.iter().map(|v| self.flatten(v, out, at)).collect::<Result<_>>()?),
            V::Rec(r) => Form::Rec(r.iter().map(|(k, v)| Ok((k.clone(), self.flatten(v, out, at)?))).collect::<Result<_>>()?),
            other => return self.err(at, format!("sim keeps numbers, not {}", kind(other))),
        })
    }
    fn restore(form: &Form, from: &mut std::slice::Iter<Num>) -> V {
        let mut next = || from.next().copied().unwrap_or(c(0.));
        match form {
            Form::N => V::N(next()),
            Form::Vec(k) => V::Vec((0..*k).map(|_| next()).collect::<Vec<_>>().into()),
            Form::List(l) => V::List(Rc::new(l.iter().map(|f| Self::restore(f, from)).collect())),
            Form::Rec(r) => V::Rec(Rc::new(r.iter().map(|(k, f)| (k.clone(), Self::restore(f, from))).collect())),
        }
    }
    fn sim_item(&mut self, sim: &Sim, i: Num, at: u32) -> Result<V> {
        let last = self.bin(Op::Min, i, c(sim.count.saturating_sub(1) as f64), at)?;
        let row = self.bin(Op::Max, last, c(0.), at)?;
        let row = self.un(Op::Floor, row, at)?;
        let row = self.bin(Op::Mul, row, c(sim.width as f64), at)?;
        let mut v = Vec::with_capacity(sim.width);
        for k in 0..sim.width {
            let k = self.bin(Op::Add, row, c(k as f64), at)?;
            v.push(self.read(sim.buffer, k, at)?);
        }
        Ok(Self::restore(&sim.form, &mut v.iter()))
    }
    fn simulate(&mut self, args: &[V], at: u32) -> Result<V> {
        let count = self.count_of(args.first().unwrap_or(&V::Nil), at, 400_000)?.max(1);
        let (init, step) = (args.get(1).cloned().unwrap_or(V::Nil), args.get(2).cloned().unwrap_or(V::Nil));
        let mut o = self.options(args.get(3), at)?;
        let dt = o.plain(self, "dt", 1. / 60.)?.clamp(1e-4, 1.);
        let sub = o.plain(self, "sub", 1.)?.clamp(1., 64.) as usize;
        o.done(self, &["dt", "sub"])?;
        self.uses_time = true;
        self.sims += 1;
        self.count = count;
        // The first state may not depend on the time either.
        let names = self.inputs.moving.clone();
        let clock = self.buffer(vec![0.; 1 + names.len() * 3]);
        let mut form = None;
        let outer = self.stepping.replace((clock, names.clone()));
        let first = self.trace(at, &mut |s, [i, ..]| {
            let v = s.call(&init, vec![V::N(i)], at)?;
            let mut out = vec![];
            form = Some(s.flatten(&v, &mut out, at)?);
            Ok(out)
        });
        let form = form.unwrap_or(Form::N);
        let state = self.buffer(vec![]);
        let build = first.and_then(|first| {
            let set = |s: &mut Self, time: f64| {
                let mut row = vec![time as f32];
                for name in &names {
                    let v = s.inputs.track.as_ref().and_then(|t| t(name, time)).or_else(|| s.inputs.knobs.get(name).cloned());
                    row.extend(v.map_or([0.; 3], |v| match v {
                        Knob::Number(v) => [v as f32, 0., 0.],
                        Knob::Color(v) => color(&v).unwrap_or_default(),
                    }));
                }
                s.buffers[clock as usize] = Arc::new(row);
            };
            set(self, 0.);
            let begin = self.launch(&first, [count, 1, 1], at)?;
            let width = begin.len() / count;
            let sim = Rc::new(Sim { form: form.clone(), width, count, buffer: state });
            let program = self.trace(at, &mut |s, [i, ..]| {
                let me = s.sim_item(&sim, i, at)?;
                let v = s.call(&step, vec![me, V::N(i), V::Sim(sim.clone()), n(dt / sub as f64)], at)?;
                let mut out = vec![];
                s.flatten(&v, &mut out, at)?;
                if out.len() != width {
                    return s.err(at, "The step must return the same fields as the first state");
                }
                Ok(out)
            })?;
            let wanted = (self.inputs.time.max(0.) / dt + 1e-6).floor() as usize;
            // The code can choose another sim at another time or length, so
            // what is kept belongs to exactly what this one works out.
            let key = hash_bytes(self.key, format!("{} {at} {count} {width} {dt} {sub} {first:?} {program:?}", self.sims).as_bytes());
            let mut steps: Steps = kept(&STEPS, key).unwrap_or_default();
            let (mut k, mut now) = steps
                .iter()
                .filter(|(k, _)| *k <= wanted)
                .max_by_key(|(k, _)| *k)
                .map_or((0, Arc::new(begin)), |(k, v)| (*k, v.clone()));
            // Keep places to restart from, so the playhead can jump back.
            let apart = (wanted / 24).max((0.5 / dt) as usize).max(1);
            while k < wanted {
                for j in 0..sub {
                    set(self, (k as f64 + j as f64 / sub as f64) * dt);
                    self.buffers[state as usize] = now;
                    now = Arc::new(self.launch(&program, [count, 1, 1], at)?);
                }
                k += 1;
                if (k % apart == 0 || k == wanted) && !steps.iter().any(|(q, _)| *q == k) {
                    steps.push((k, now.clone()));
                }
            }
            let size = |s: &Steps| s.iter().map(|(_, v)| v.len() * 4).sum::<usize>();
            while size(&steps) > 48 << 20 && steps.len() > 2 {
                steps.remove(steps.len() / 2);
            }
            keep(&STEPS, key, steps);
            self.buffers[state as usize] = now;
            Ok(sim)
        });
        self.stepping = outer;
        self.count = 0;
        let sim = build?;
        Ok(V::Sim(sim))
    }

    // Shapes.
    fn options(&self, v: Option<&V>, at: u32) -> Result<Options> {
        match v {
            None | Some(V::Nil) => Ok(Options { fields: vec![], at }),
            Some(V::Rec(r)) => Ok(Options { fields: r.to_vec(), at }),
            Some(other) => self.err(at, format!("Expected {{options}}, not {}", kind(other))),
        }
    }
    fn shape(&mut self, name: &'static str, args: &[V], at: u32) -> Result<V> {
        if !self.tapes.is_empty() {
            return self.err(at, format!("{name} makes a shape, so it cannot run for each point; make it before and use copies"));
        }
        if name == "sim" {
            return self.simulate(args, at);
        }
        if name == "sky" {
            return self.paint_sky(args, at);
        }
        let timed = std::mem::replace(&mut self.uses_time, false);
        let wants = match name {
            "box" => 3,
            "cyl" | "cone" | "torus" | "capsule" | "plane" | "copies" | "warp" | "prism" => 2,
            _ => 1,
        };
        // Options come last wherever the other arguments stop.
        let split = args.iter().take(wants).position(|v| matches!(v, V::Rec(_))).unwrap_or(wants.min(args.len()));
        let mut o = self.options(args.get(split), at)?;
        // More options after the first ones add to them.
        for more in args.iter().skip(split + 1) {
            for (k, v) in self.options(Some(more), at)?.fields {
                o.take(&k);
                o.fields.push((k, v));
            }
        }
        let args = &args[..split];
        let number = |s: &Self, k: usize, d: f64| args.get(k).map_or(Ok(d), |v| s.plain(v, at)).map(|v| v as f32);
        let mut colors = None;
        let mut volume = None;
        let mut places = vec![];
        let mut palette = None;
        let mut inherited = None;
        let (mut look, mut rest) = (None, None);
        let mut fewer: Option<Fewer> = None;
        let round = !o.any(&["n"]);
        let geo = match name {
            "box" => {
                let [w, h, d] = match args {
                    [] => [1.; 3],
                    [one] => self.fixed(one, at)?,
                    _ => [number(self, 0, 1.)?, number(self, 1, 1.)?, number(self, 2, 0.1)?],
                };
                let r = o.plain(self, "r", 0.)? as f32;
                Geo::boxed(w, h, d, r, o.count(self, "n", if r > 0. { 4 } else { 1 }, 256)?)
            }
            "sphere" | "cyl" | "cone" | "torus" | "capsule" => {
                let (a, b, sides) = match name {
                    "sphere" => (1., 0., 96),
                    "torus" => (1., 0.3, 96),
                    "capsule" => (0.25, 1., 48),
                    _ => (0.5, 1., 64),
                };
                let (a, b) = (number(self, 0, a)?, number(self, 1, b)?);
                let top = match name { "cyl" => o.plain(self, "top", f64::from(a))? as f32, _ => 0. };
                let make = move |n: usize| match name {
                    "sphere" if n < DOT => Geo::dot(a),
                    "sphere" => Geo::ball(a, n.max(6)),
                    "torus" => Geo::ring(a, b, n.max(8)),
                    "capsule" => Geo::capsule(a, b, n.max(8)),
                    _ => Geo::tapered(a, top, b, n.max(3)),
                };
                if round || self.inputs.light {
                    fewer = Some(Rc::new(make));
                }
                let n = o.count(self, "n", sides, 1024)?;
                make(if name == "sphere" { n.max(DOT) } else { n })
            }
            "plane" => {
                let (w, d) = (number(self, 0, 10.)?, number(self, 1, f64::from(number(self, 0, 10.)?))?);
                let k = o.count(self, "n", 1, 1024)? + 1;
                let pts: Vec<f32> = (0..k * k).flat_map(|q| [
                    w * ((q % k) as f32 / (k - 1) as f32 - 0.5), 0., d * ((q / k) as f32 / (k - 1) as f32 - 0.5),
                ]).collect();
                Geo::sheet(&pts, k, k)
            }
            "lathe" | "prism" => {
                let V::List(points) = args.first().cloned().unwrap_or(V::Nil) else {
                    return self.err(at, format!("{name} takes a list of [x, y] points"));
                };
                let mut out = vec![];
                for p in points.iter() {
                    let v = self.fixed(p, at)?;
                    out.push([v[0], v[1]]);
                }
                if name == "lathe" {
                    if out.len() < 2 {
                        return self.err(at, "lathe needs two points or more");
                    }
                    Geo::lathe(&out, o.count(self, "n", 96, 1024)?.max(3))
                } else {
                    match Geo::prism(&out, number(self, 1, 0.2)?) {
                        Some(g) => g,
                        None => return self.err(at, "prism needs an outline that does not cross itself"),
                    }
                }
            }
            "text" => {
                let Some(V::Str(text)) = args.first() else { return self.err(at, "text takes the words, as text(\"HI\", {size, depth, bevel, font, weight})") };
                let font = match o.take("font") {
                    None => None,
                    Some(V::Str(f)) => Some(f.to_string()),
                    Some(_) => return self.err(at, "font is a family's name, such as \"Futura\""),
                };
                // The size is the letters', not a scale.
                let size = o.plain(self, "size", 1.)?;
                let ask = crate::Letters {
                    text: text.to_string(),
                    font,
                    weight: o.plain(self, "weight", 700.)? as f32,
                    size: size as f32,
                    depth: o.plain(self, "depth", size * 0.25)?.max(0.) as f32,
                    bevel: o.plain(self, "bevel", size * 0.02)?.max(0.) as f32,
                    spacing: o.plain(self, "spacing", 0.)? as f32,
                    line: o.plain(self, "line", 1.2)? as f32,
                };
                let Some(make) = crate::LETTERING.get() else { return self.err(at, "Text is not available here") };
                match make(&ask) {
                    Ok(g) => {
                        if !self.letters.contains(&ask) {
                            self.letters.push(ask);
                        }
                        (*g).clone()
                    }
                    Err(e) => return self.err(at, e),
                }
            }
            "surf" => {
                let (w, h) = match o.take("n") {
                    Some(V::Vec(v)) if v.len() == 2 => (self.count_of(&V::N(v[0]), at, 2048)?, self.count_of(&V::N(v[1]), at, 2048)?),
                    Some(v) => {
                        let k = self.count_of(&v, at, 2048)?;
                        (k, k)
                    }
                    None => (128, 128),
                };
                let (mut w, mut h) = (w.max(1), h.max(1));
                if self.coarser(w * h * 2 > MOVING) {
                    let k = (MOVING as f64 / (w * h * 2) as f64).sqrt();
                    (w, h) = (((w as f64 * k) as usize).max(1), ((h as f64 * k) as usize).max(1));
                }
                let (w, h) = (w + 1, h + 1);
                let f = args.first().cloned().unwrap_or(V::Nil);
                let pts = self.kernel([w, h, 1], at, &mut |s, [i, j, _]| {
                    let u = s.bin(Op::Div, i, c((w - 1) as f64), at)?;
                    let v = s.bin(Op::Div, j, c((h - 1) as f64), at)?;
                    let p = s.call(&f, vec![V::N(u), V::N(v)], at)?;
                    Ok(s.triple(&p, at)?.to_vec())
                })?;
                Geo::sheet(&pts, w, h)
            }
            "lines" => {
                let count = o.count(self, "n", 1, 400_000)?;
                let seg = o.count(self, "seg", if count > 20_000 { 5 } else if count > 200 { 12 } else { 48 }, 4096)?.max(1);
                let sides = o.count(self, "sides", if count > 5000 { 3 } else if count > 200 { 5 } else { 12 }, 64)?.max(3);
                let radius = o.take("r").unwrap_or_else(|| n(0.01));
                let taper = o.plain(self, "taper", 0.)?.clamp(0., 1.);
                if count * seg * sides * 2 > MAX_TRIANGLES {
                    return self.err(at, format!("{count} lines of {seg} segments is too many triangles; lower n or seg"));
                }
                let (mut seg, mut sides) = (seg, sides);
                let fine = count * seg * sides * 2 > MOVING && (sides > 3 || seg > 4);
                self.fine[1] |= fine;
                if fine && self.inputs.light {
                    sides = 3;
                    let fits = MOVING / (count * sides * 2).max(1);
                    seg = seg.min(fits.max(4));
                }
                let f = args.first().cloned().unwrap_or(V::Nil);
                self.count = count;
                let rows = self.kernel([seg + 1, count, 1], at, &mut |s, [j, i, _]| {
                    let v = s.bin(Op::Div, j, c(seg as f64), at)?;
                    let p = s.call(&f, vec![V::N(v), V::N(i)], at)?;
                    let mut out = s.triple(&p, at)?.to_vec();
                    let r = if matches!(radius, V::Fn(_)) { s.call(&radius, vec![V::N(v), V::N(i)], at)? } else { radius.clone() };
                    let mut r = s.num(&r, at)?;
                    if taper > 0. {
                        let k = s.bin(Op::Mul, v, c(taper), at)?;
                        let k = s.bin(Op::Sub, c(1.), k, at)?;
                        r = s.bin(Op::Mul, r, k, at)?;
                    }
                    out.push(r);
                    Ok(out)
                })?;
                self.count = 0;
                let (mut pts, mut rad) = (Vec::with_capacity(rows.len()), Vec::with_capacity(rows.len() / 4));
                for r in rows.chunks_exact(4) {
                    pts.extend(&r[..3]);
                    rad.push(r[3].max(0.));
                }
                Geo::strands(&pts, &rad, count, seg, sides)
            }
            "solid" => self.solid(args.first().unwrap_or(&V::Nil), &mut o, at)?,
            "volume" => {
                volume = Some(self.volume(args.first().unwrap_or(&V::Nil), &mut o, at)?);
                Geo::default()
            }
            "layer" => {
                let Some(V::Str(want)) = args.first() else { return self.err(at, "layer takes a layer's name") };
                if !self.wants.iter().any(|w| **w == **want) {
                    self.wants.push(want.to_string());
                }
                let Some(g) = self.inputs.layers.get(&**want) else {
                    return self.err(at, format!("No 3D model layer is named {want}"));
                };
                self.uses_time |= timed;
                self.shapes.push(Shape {
                    geo: g.clone(), colors: vec![], palette: vec![None], faces: vec![], places: vec![], volume: None, drawn: false, apart: 0., moves: false, fewer: None,
                    look: None,
                    rest: None,
                });
                return Ok(V::Shape(self.shapes.len() - 1));
            }
            "warp" => {
                let Some(V::Shape(k)) = args.first() else { return self.err(at, "warp takes a shape, then (p, n, uv) => point") };
                let k = *k;
                let f = args.get(1).cloned().unwrap_or(V::Nil);
                self.shapes[k].drawn = false;
                self.uses_time |= self.shapes[k].moves;
                let base = self.baked(k, at)?;
                let mut g = (*base.geo).clone();
                let rows = self.vertices(&base.geo, at, &mut |s, a| {
                    let p = s.call(&f, a, at)?;
                    Ok(s.triple(&p, at)?.to_vec())
                })?;
                g.positions = rows.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
                g.smooth();
                inherited = Some((base.colors, base.palette, base.faces, base.look, base.rest));
                g
            }
            _ => {
                // copies
                let Some(V::Shape(k)) = args.first() else { return self.err(at, "copies takes a shape, then i => place") };
                let k = *k;
                self.shapes[k].drawn = false;
                self.uses_time |= self.shapes[k].moves;
                let count = o.count(self, "n", 100, 400_000)?;
                let f = args.get(1).cloned().unwrap_or(V::Nil);
                let mut base = self.baked(k, at)?;
                // Many round things are small; share the triangles out.
                if let Some(make) = base.fewer.clone().filter(|_| base.colors.is_empty() && base.faces.is_empty()) {
                    let mut sides = 96;
                    let fine = base.geo.triangles.len() * count > MOVING;
                    let (easy, least) = if self.coarser(fine) { (MOVING, DOT - 1) } else { (EASY, 8) };
                    while base.geo.triangles.len() * count > easy && sides > least {
                        sides = (sides * 4 / 5).max(least);
                        let lighter = make(sides);
                        if lighter.triangles.len() < base.geo.triangles.len() {
                            base.geo = Arc::new(lighter);
                        }
                    }
                }
                return self.copies(base, &f, count, o, timed, at);
            }
        };
        let own = o.any(&["color", "mat", "glow", "shade"]) || o.fields.iter().any(|(k, _)| material::field(k).is_some());
        if name == "volume" {
            colors = Some(vec![]);
        }
        let mut faces = vec![];
        if let Some((c0, p0, f0, l0, r0)) = inherited
            && !own
        {
            colors = Some(c0);
            palette = Some(p0);
            faces = f0;
            (look, rest) = (l0, r0);
        }
        let (at0, rot, size) = (o.take("at"), o.take("rot"), o.take("size"));
        let mut geo = Arc::new(geo);
        if at0.is_some() || rot.is_some() || size.is_some() {
            let get = |v: Option<V>, d: P3| v.map_or(Ok(d), |v| self.fixed(&v, at));
            let m = geo::matrix(get(at0, [0.; 3])?, get(rot, [0.; 3])?, get(size, [1.; 3])?);
            if volume.is_some() {
                return self.err(at, "Move a volume by moving p in its function");
            }
            // Colours are read where the shape was made, before it moves.
            let (c1, p1, f1, l1) = self.painted(&geo, &mut o, own, at)?;
            if palette.is_none() {
                (colors, palette, faces, look, rest) = (Some(c1), Some(p1), f1, l1, Some(geo.clone()));
            }
            geo = Arc::new(geo.moved(&m));
            fewer = fewer.map(|f| Rc::new(move |n| f(n).moved(&m)) as Fewer);
        } else if palette.is_none() && volume.is_none() {
            let (c1, p1, f1, l1) = self.painted(&geo, &mut o, own, at)?;
            (colors, palette, faces, look, rest) = (Some(c1), Some(p1), f1, l1, Some(geo.clone()));
        }
        let hide = o.plain(self, "hide", 0.)? != 0.;
        let apart = o.plain(self, "apart", f64::from(u8::from(name == "plane")))? as f32;
        let more: &[&str] = match name {
            "box" => &["r", "n"],
            "surf" | "sphere" | "cone" | "torus" | "capsule" | "plane" | "lathe" => &["n"],
            "cyl" => &["n", "top"],
            "lines" => &["n", "seg", "sides", "r", "taper"],
            "solid" => &["n", "box"],
            "text" => &["depth", "bevel", "font", "weight", "spacing", "line"],
            "volume" => &["n", "box", "color", "glow", "scatter", "density"],
            _ => &[],
        };
        o.done(self, more)?;
        // A strand is thinner than a pixel, so its corners say all there is.
        if name == "lines" {
            look = look.and_then(|l: Arc<Look>| l.shade.is_some().then(|| Arc::new(Look { paint: None, paints: vec![], ..(*l).clone() })));
        }
        let moves = self.uses_time;
        self.uses_time |= timed;
        places.clear();
        self.shapes.push(Shape {
            geo,
            colors: colors.unwrap_or_default(),
            palette: palette.unwrap_or_else(|| vec![None]),
            faces,
            places,
            volume,
            drawn: !hide,
            apart,
            moves,
            fewer,
            look,
            rest,
        });
        Ok(V::Shape(self.shapes.len() - 1))
    }

    /// Place, hide or change the look of the shapes made since `first`.
    fn dress(&mut self, which: std::ops::Range<usize>, common: Vec<(Rc<str>, V)>, at: u32) -> Result<()> {
        let mut o = Options { fields: common, at };
        let hide = o.plain(self, "hide", 0.)? != 0.;
        let (to, rot, size) = (o.take("at"), o.take("rot"), o.take("size"));
        let get = |s: &Self, v: &Option<V>, d: P3| v.as_ref().map_or(Ok(d), |v| s.fixed(v, at));
        let moved = to.is_some() || rot.is_some() || size.is_some();
        let m = geo::matrix(get(self, &to, [0.; 3])?, get(self, &rot, [0.; 3])?, get(self, &size, [1.; 3])?);
        let looks: Vec<(&'static str, f32)> = o.fields.iter()
            .filter_map(|(k, v)| material::field(k).map(|f| Ok((f, self.plain(v, at)? as f32)))).collect::<Result<_>>()?;
        for k in which {
            if moved && self.shapes[k].volume.is_some() {
                return self.err(at, "A volume cannot be turned or resized; use its own options");
            }
            let s = &mut self.shapes[k];
            s.drawn &= !hide;
            if moved && s.places.is_empty() {
                s.geo = Arc::new(s.geo.moved(&m));
            }
            for (place, _) in s.places.iter_mut().filter(|_| moved) {
                *place = geo::after(&m, place);
            }
            if s.look.as_ref().is_some_and(|l| l.paints.iter().any(|(n, _)| looks.iter().any(|(f, _)| f == n))) {
                s.look = None;
            }
            for look in s.palette.iter_mut().filter(|_| !looks.is_empty()) {
                let look = look.get_or_insert_default();
                looks.iter().for_each(|(f, v)| look.set(f, *v));
            }
        }
        Ok(())
    }

    /// `sky(d => colour)`: what is seen, and what lights the scene, in every
    /// direction. Colours above 1 are brighter than white.
    fn paint_sky(&mut self, args: &[V], at: u32) -> Result<V> {
        let o = self.options(args.get(1), at)?;
        let f = match args.first() {
            Some(f @ V::Fn(_)) => f.clone(),
            Some(v) if self.nums(v, at).is_ok() => v.clone(),
            _ => return self.err(at, "sky takes d => colour, where d is the direction looked in, or skies({top, low, sun, cover, …})"),
        };
        let exact = self.exact(3, at, &mut |s, d| {
            let v = if matches!(f, V::Fn(_)) { s.call(&f, vec![V::Vec(d.into())], at)? } else { f.clone() };
            Ok(s.triple(&v, at)?.to_vec())
        }).unwrap_or_default();
        let outer = std::mem::replace(&mut self.uses_time, false);
        let mut wide = SKY;
        let program = loop {
            let program = self.trace(at, &mut |s, [i, j, _]| {
                // Texels run from straight up to straight down, and around +z.
                let turn = |s: &mut Self, v: Num| -> Result<Num> {
                    let v = s.bin(Op::Add, v, c(0.5), at)?;
                    s.bin(Op::Mul, v, c(std::f64::consts::TAU / wide as f64), at)
                };
                let (a, b) = (turn(s, i)?, turn(s, j)?);
                let (sa, ca, sb, cb) = (s.un(Op::Sin, a, at)?, s.un(Op::Cos, a, at)?, s.un(Op::Sin, b, at)?, s.un(Op::Cos, b, at)?);
                let (x, z) = (s.bin(Op::Mul, sb, sa, at)?, s.bin(Op::Mul, sb, ca, at)?);
                let v = if matches!(f, V::Fn(_)) { s.call(&f, vec![V::Vec([x, cb, z].into())], at)? } else { f.clone() };
                Ok(s.triple(&v, at)?.to_vec())
            })?;
            // One that moves is painted anew for every picture. The camera
            // sees `exact`, so this one only lights things.
            self.fine[1] |= self.uses_time;
            if !(self.uses_time && self.inputs.light && exact.is_some() && wide == SKY) {
                break program;
            }
            wide = SKY / 2;
        };
        o.done(self, &[])?;
        let rows = self.launch(&program, [wide, wide / 2, 1], at)?;
        self.uses_time |= outer;
        let pixels = rows.chunks_exact(3).map(|r| material::linear([r[0], r[1], r[2]].map(|v| if v.is_finite() { v.clamp(0., 200.) } else { 0. }))).collect();
        self.sky = Some(Arc::new(Sky { width: wide, height: wide / 2, pixels, exact }));
        Ok(V::Nil)
    }

    /// The shape as plain triangles, with any copies written out.
    fn baked(&self, k: usize, at: u32) -> Result<Shape> {
        let s = &self.shapes[k];
        if s.volume.is_some() {
            return self.err(at, "A volume cannot be bent or copied");
        }
        let (mut geo, mut colors, mut faces, mut rest) = (s.geo.clone(), s.colors.clone(), s.faces.clone(), s.rest.clone());
        if !s.places.is_empty() {
            let mut g = Geo::default();
            (colors, faces) = (vec![], vec![]);
            if s.places.len() * s.geo.triangles.len() > MAX_TRIANGLES {
                return self.err(at, "Too many triangles to copy again");
            }
            for (i, (m, face)) in s.places.iter().enumerate() {
                let mut one = s.geo.moved(m);
                one.item = vec![i as f32; one.positions.len()];
                g.append(&one);
                colors.extend(&s.colors);
                faces.extend(std::iter::repeat_n(*face, s.geo.triangles.len()));
            }
            geo = Arc::new(g);
            if let Some(r) = rest.as_mut().filter(|_| s.look.is_some()) {
                let mut all = Geo::default();
                s.places.iter().for_each(|_| all.append(r));
                *r = Arc::new(all);
            }
        }
        Ok(Shape {
            geo, colors, faces, rest,
            palette: s.palette.clone(), look: s.look.clone(), places: vec![], volume: None, drawn: true, apart: 0., moves: s.moves,
            fewer: s.fewer.clone(),
        })
    }
    /// Run a function for every vertex as (p, n, uv, i).
    fn vertices(&mut self, geo: &Geo, at: u32, f: &mut dyn FnMut(&mut Self, Vec<V>) -> Result<Vec<Num>>) -> Result<Vec<f32>> {
        let mut data = Vec::with_capacity(geo.positions.len() * 9);
        for (k, ((p, q), uv)) in geo.positions.iter().zip(&geo.normals).zip(&geo.uvs).enumerate() {
            data.extend(p);
            data.extend(q);
            data.extend(uv);
            data.push(geo.item.get(k).copied().unwrap_or(0.));
        }
        let buffer = self.buffer(data);
        let out = self.kernel([geo.positions.len(), 1, 1], at, &mut |s, [i, ..]| {
            let row = s.bin(Op::Mul, i, c(9.), at)?;
            let mut v = [c(0.); 9];
            for (j, v) in v.iter_mut().enumerate() {
                let k = s.bin(Op::Add, row, c(j as f64), at)?;
                *v = s.read(buffer, k, at)?;
            }
            f(s, vec![
                V::Vec([v[0], v[1], v[2]].into()),
                V::Vec([v[3], v[4], v[5]].into()),
                V::Vec([v[6], v[7]].into()),
                V::N(v[8]),
            ])
        });
        // Large and used once.
        self.buffers[buffer as usize] = Arc::default();
        out
    }
    /// The base material and the options that differ by place.
    fn material(&mut self, o: &mut Options, at: u32) -> Result<(Material, Vec<(&'static str, V)>)> {
        let mut m = Material::default();
        if let Some(v) = o.take("mat") {
            let V::Str(name) = &v else { return self.err(at, format!("mat is one of {}", PRESETS.join(", "))) };
            m = match Material::preset(name) {
                Some(m) => m,
                None => return self.err(at, format!("Unknown mat {name}; use {}", PRESETS.join(", "))),
            };
        }
        let mut varying = vec![];
        if let Some(v) = o.take("color") {
            if matches!(v, V::Fn(_)) { varying.push(("color", v)) } else { m.color = material::linear(self.fixed(&v, at)?) }
        }
        if let Some(v) = o.take("glow") {
            match v {
                V::Fn(_) => varying.push(("glow", v)),
                V::N(_) if varying.iter().any(|(n, _)| *n == "color") => varying.push(("glow", v)),
                V::N(_) => m.glow = m.color.map(|c| c * self.plain(&v, at).unwrap_or(0.).max(0.) as f32),
                _ => m.glow = material::linear(self.fixed(&v, at)?),
            }
        }
        let given: Vec<_> = o.fields.iter().filter_map(|(k, v)| material::field(k).map(|f| (k.clone(), f, v.clone()))).collect();
        for (key, field, v) in given {
            o.take(&key);
            match &v {
                V::Fn(_) => varying.push((field, v)),
                // A colour for an amount, as in sheen: #fff, is how bright it is.
                V::Vec(c) if c.len() == 3 => m.set(field, self.fixed(&v, at)?.into_iter().fold(0., f32::max)),
                _ => m.set(field, self.plain(&v, at)? as f32),
            }
        }
        Ok((m, varying))
    }
    #[allow(clippy::type_complexity)]
    fn painted(&mut self, geo: &Geo, o: &mut Options, own: bool, at: u32) -> Result<Painted> {
        if !own {
            return Ok((vec![], vec![None], vec![], None));
        }
        let shade = o.take("shade");
        let (mut base, varying) = self.material(o, at)?;
        let mut look = Look::default();
        if let Some(f) = shade {
            look.shade = Some(self.shaded(&f, at)?);
        }
        if varying.is_empty() || geo.positions.is_empty() {
            return Ok((vec![], vec![Some(base)], vec![], look.shade.is_some().then(|| Arc::new(look))));
        }
        // Where the renderer cannot run it, the corners stand for the rest.
        if let Ok(Some((paint, paints))) = self.paint(&varying, at) {
            look.paint = Some(paint);
            look.paints = paints;
        }
        let look = (look != Look::default()).then(|| Arc::new(look));
        let mut layout = vec![];
        let rows = self.vertices(geo, at, &mut |s, a| {
            let mut out = vec![];
            layout.clear();
            for (name, f) in &varying {
                let v = if matches!(f, V::Fn(_)) { s.call(f, a.clone(), at)? } else { f.clone() };
                let v = match (*name, &v) {
                    ("color", _) => s.triple(&v, at)?.to_vec(),
                    ("glow", V::N(k)) => vec![*k],
                    ("glow", _) => s.triple(&v, at)?.to_vec(),
                    _ => vec![s.num(&v, at)?],
                };
                layout.push((*name, out.len(), v.len()));
                out.extend(v);
            }
            Ok(out)
        })?;
        let width = layout.iter().map(|l| l.2).sum::<usize>();
        let mut colors = vec![];
        if let Some((_, k, _)) = layout.iter().find(|l| l.0 == "color") {
            colors = rows.chunks_exact(width).map(|r| [r[*k], r[k + 1], r[k + 2]].map(|v| v.clamp(0., 1.))).collect();
            base.color = [1.; 3];
        }
        let others: Vec<_> = layout.iter().filter(|l| l.0 != "color").copied().collect();
        if others.is_empty() {
            return Ok((colors, vec![Some(base)], vec![], look));
        }
        // The renderer shades a triangle from a palette, so nearby values share one.
        let mut cells: Vec<Material> = Vec::with_capacity(geo.triangles.len());
        for t in &geo.triangles {
            let mean = |k: usize| t.iter().map(|i| rows[*i as usize * width + k]).sum::<f32>() / 3.;
            let mut m = base;
            for (name, k, len) in &others {
                if *name == "glow" {
                    let tint = if *len == 3 {
                        material::linear([mean(*k), mean(k + 1), mean(k + 2)])
                    } else {
                        let own = if colors.is_empty() { base.color } else {
                            let c = t.iter().fold([0.; 3], |s, i| geo::add(s, colors[*i as usize]));
                            material::linear(geo::mul(c, 1. / 3.))
                        };
                        own.map(|c| c * mean(*k).max(0.))
                    };
                    m.glow = tint;
                } else {
                    m.set(name, mean(*k));
                }
            }
            cells.push(m);
        }
        let (palette, faces) = palette(&cells);
        Ok((colors, palette, faces, look))
    }
    /// What varies over a surface, as numbers the renderer works out itself.
    #[allow(clippy::type_complexity)]
    fn paint(&mut self, varying: &[(&'static str, V)], at: u32) -> Result<Option<(Flat, Vec<(&'static str, usize)>)>> {
        let sharp: Vec<_> = varying.iter().filter(|(k, _)| ["color", "glow", "rough", "metal", "coat"].contains(k)).cloned().collect();
        if sharp.is_empty() {
            return Ok(None);
        }
        let mut paints = vec![];
        let flat = self.exact(9, at, &mut |s, v| {
            let place = [V::Vec(v[..3].into()), V::Vec(v[3..6].into()), V::Vec(v[6..8].into()), V::N(v[8])];
            let mut out = vec![];
            paints.clear();
            for (name, f) in &sharp {
                let v = if matches!(f, V::Fn(_)) { s.call(f, place.to_vec(), at)? } else { f.clone() };
                let v = match (*name, &v) {
                    ("glow", V::N(k)) => vec![*k],
                    ("color" | "glow", _) => s.triple(&v, at)?.to_vec(),
                    _ => vec![s.num(&v, at)?],
                };
                paints.push((*name, v.len()));
                out.extend(v);
            }
            Ok(out)
        })?;
        Ok(flat.map(|f| (f, paints)))
    }
    /// `shade: s => colour`, which draws the surface itself: `s` holds how it
    /// is lit and seen, and nothing else is added.
    fn shaded(&mut self, f: &V, at: u32) -> Result<Flat> {
        if !matches!(f, V::Fn(_)) {
            return self.err(at, "shade is a function: s => s.color*(s.light>.5 ? 1 : .5)");
        }
        let flat = self.exact(Look::INPUTS, at, &mut |s, v| {
            let vec = |k: usize, n: usize| V::Vec(v[k..k + n].into());
            let told: Vec<(Rc<str>, V)> = vec![
                ("p".into(), vec(0, 3)), ("uv".into(), vec(6, 2)), ("i".into(), V::N(v[8])),
                ("n".into(), vec(9, 3)), ("eye".into(), vec(12, 3)), ("to".into(), vec(15, 3)),
                ("color".into(), vec(18, 3)), ("light".into(), V::N(v[21])), ("tint".into(), vec(22, 3)),
            ];
            let v = s.call(f, vec![V::Rec(Rc::new(told))], at)?;
            Ok(s.triple(&v, at)?.to_vec())
        })?;
        match flat {
            Some(flat) => Ok(flat),
            None => self.err(at, "shade is too long, or reads a sim or a shape; work that out before and pass it in with i or color"),
        }
    }
    fn copies(&mut self, base: Shape, f: &V, count: usize, mut o: Options, timed: bool, at: u32) -> Result<V> {
        self.count = count;
        let mut layout: Vec<(Rc<str>, usize, usize)> = vec![];
        let rows = self.kernel([count, 1, 1], at, &mut |s, [i, ..]| {
            let v = s.call(f, vec![V::N(i)], at)?;
            let fields = match &v {
                V::Rec(r) => r.to_vec(),
                _ => vec![("at".into(), v.clone())],
            };
            layout.clear();
            let mut out = vec![];
            for (name, v) in fields {
                let name: Rc<str> = match &*name { "p" | "pos" | "position" => "at".into(), "scale" => "size".into(), _ => name };
                if matches!(v, V::Nil) {
                    continue;
                }
                let v = match &*name {
                    "at" | "rot" | "dir" | "size" | "color" => s.triple(&v, at)?.to_vec(),
                    "glow" => match &v { V::N(k) => vec![*k], _ => s.triple(&v, at)?.to_vec() },
                    other if material::field(other).is_some() => vec![s.num(&v, at)?],
                    other => return s.err(at, format!("copies places take at, rot, dir, size, color and glow, not {other}")),
                };
                layout.push((name, out.len(), v.len()));
                out.extend(v);
            }
            Ok(out)
        })?;
        self.count = 0;
        let own = o.any(&["color", "mat", "glow", "shade"]) || o.fields.iter().any(|(k, _)| material::field(k).is_some());
        let mut palette_all = base.palette.clone();
        let (mut colors, mut faces) = (base.colors.clone(), base.faces.clone());
        let (mut look, mut rest) = (base.look.clone(), base.rest.clone());
        if own {
            (colors, palette_all, faces, look) = self.painted(&base.geo, &mut o, true, at)?;
            rest = Some(base.geo.clone());
        }
        let hide = o.plain(self, "hide", 0.)? != 0.;
        let apart = o.plain(self, "apart", 0.)? as f32;
        o.done(self, &["n"])?;
        let width = layout.iter().map(|l| l.2).sum::<usize>().max(1);
        let find = |name: &str| layout.iter().find(|l| &*l.0 == name).map(|l| (l.1, l.2));
        let (at_, rot, dir, size) = (find("at"), find("rot"), find("dir"), find("size"));
        let varied: Vec<_> = layout.iter().filter(|l| &*l.0 == "color" || &*l.0 == "glow" || material::field(&l.0).is_some()).cloned().collect();
        let (mut places, mut looks) = (Vec::with_capacity(count), Vec::new());
        let one = palette_all.first().copied().flatten();
        for row in rows.chunks_exact(width).take(count) {
            let get = |k: Option<(usize, usize)>, d: P3| k.map_or(d, |(k, _)| [row[k], row[k + 1], row[k + 2]]);
            let s = get(size, [1.; 3]);
            if s.iter().any(|v| v.abs() < 1e-5) {
                continue;
            }
            let p = get(at_, [0.; 3]);
            let m = match dir {
                Some(_) => geo::aimed(p, get(dir, [0., 1., 0.]), s),
                None => geo::matrix(p, get(rot, [0.; 3]), s),
            };
            places.push((m, 0u16));
            if !varied.is_empty() {
                let mut look = one.unwrap_or_default();
                for (name, k, _) in varied.iter().filter(|l| &*l.0 == "color") {
                    let _ = name;
                    look.color = material::linear([row[*k], row[k + 1], row[k + 2]]);
                }
                for (name, k, len) in varied.iter().filter(|l| &*l.0 != "color") {
                    match (&**name, len) {
                        ("glow", 1) => look.glow = look.color.map(|c| c * row[*k].max(0.)),
                        ("glow", _) => look.glow = material::linear([row[*k], row[k + 1], row[k + 2]]),
                        (name, _) => look.set(material::field(name).unwrap_or(""), row[*k]),
                    }
                }
                looks.push(look);
            }
        }
        if places.len() * base.geo.triangles.len() > MAX_TRIANGLES * 4 {
            return self.err(at, "Too many copies of a detailed shape; lower n");
        }
        if !looks.is_empty() {
            // Only one-material shapes take a look per copy.
            let (p, chosen) = palette(&looks);
            if palette_all.len() > 1 {
                return self.err(at, "Copies of a shape with several materials cannot change colour");
            }
            palette_all = p;
            for (place, k) in places.iter_mut().zip(chosen) {
                place.1 = k;
            }
        }
        let moves = self.uses_time;
        self.uses_time |= timed;
        if places.is_empty() {
            faces.clear();
        }
        self.shapes.push(Shape {
            geo: if places.is_empty() { Arc::default() } else { base.geo },
            colors: if places.is_empty() { std::mem::take(&mut colors).into_iter().take(0).collect() } else { colors },
            palette: palette_all,
            faces,
            places,
            volume: None,
            drawn: !hide,
            apart,
            moves,
            fewer: None,
            look,
            rest,
        });
        Ok(V::Shape(self.shapes.len() - 1))
    }

    /// The box a field is sampled in: the one given, or the one it fills.
    fn region(&mut self, f: &V, o: &mut Options, density: bool, at: u32) -> Result<(P3, P3)> {
        if let Some(b) = o.take("box") {
            let pair = |s: &Self, v: &V| -> Result<(P3, P3)> {
                match v {
                    V::List(l) if l.len() == 2 => Ok((s.fixed(&l[0], at)?, s.fixed(&l[1], at)?)),
                    _ => {
                        let v = s.fixed(v, at)?;
                        Ok((geo::mul(v, -0.5), geo::mul(v, 0.5)))
                    }
                }
            };
            let (lo, hi) = pair(self, &b)?;
            if (0..3).any(|k| hi[k] <= lo[k]) {
                return self.err(at, "box is [width, height, depth] or [[x,y,z], [x,y,z]] from low to high");
            }
            return Ok((lo, hi));
        }
        let (mut lo, mut hi) = ([-24f32; 3], [24f32; 3]);
        for round in 0..3 {
            let k = 40usize;
            let step: P3 = std::array::from_fn(|a| (hi[a] - lo[a]) / k as f32);
            let reach = geo::dot(step, step).sqrt() * 0.55;
            let field = self.sample(f, [k; 3], geo::add(lo, geo::mul(step, 0.5)), step, at)?;
            let (mut a, mut b) = ([f32::MAX; 3], [f32::MIN; 3]);
            for (i, v) in field.iter().enumerate() {
                if if density { *v > 1e-4 } else { *v < reach } {
                    let p = [i % k, i / k % k, i / k / k];
                    for q in 0..3 {
                        a[q] = a[q].min(lo[q] + p[q] as f32 * step[q]);
                        b[q] = b[q].max(lo[q] + (p[q] + 1) as f32 * step[q]);
                    }
                }
            }
            if a[0] > b[0] {
                if round == 0 {
                    self.note(at, if density { "this volume is empty within 24 units; give box:[w,h,d] if it is small" } else {
                        "this solid is empty: its function must be negative inside; give box:[w,h,d] if it is small"
                    });
                    return Ok(([-0.5; 3], [0.5; 3]));
                }
                return Ok((lo, hi));
            }
            // A thin shell between samples may reach past the cells that saw it.
            let pad = if density { 1. } else { 0.25 };
            lo = std::array::from_fn(|q| (a[q] - step[q] * pad).max(-24.));
            hi = std::array::from_fn(|q| (b[q] + step[q] * pad).min(24.));
        }
        Ok((lo, hi))
    }
    fn sample(&mut self, f: &V, dims: [usize; 3], lo: P3, step: P3, at: u32) -> Result<Vec<f32>> {
        self.kernel(dims, at, &mut |s, i| {
            let mut p = vec![];
            for a in 0..3 {
                let v = s.bin(Op::Mul, i[a], c(f64::from(step[a])), at)?;
                p.push(s.bin(Op::Add, v, c(f64::from(lo[a])), at)?);
            }
            let v = s.call(f, vec![V::Vec(p.into())], at)?;
            Ok(vec![s.num(&v, at)?])
        })
    }
    /// Whether to make a surface coarser, which is `fine`: only while moving.
    fn coarser(&mut self, fine: bool) -> bool {
        self.fine[0] |= fine;
        fine && self.inputs.light && !self.whole
    }
    fn solid(&mut self, f: &V, o: &mut Options, at: u32) -> Result<Geo> {
        let mut cells = o.count(self, "n", 96, 320)?.max(8);
        if self.coarser(cells > MOVING_CELLS) {
            cells = MOVING_CELLS;
        }
        let (lo, hi) = self.region(f, o, false, at)?;
        let size = geo::sub(hi, lo);
        let cell = size.iter().fold(0f32, |a, b| a.max(*b)) / cells as f32;
        let dims: [usize; 3] = std::array::from_fn(|a| (size[a] / cell).ceil().max(2.) as usize + 1);
        let step: P3 = std::array::from_fn(|a| size[a] / (dims[a] - 1) as f32);
        let mut field = self.sample(f, dims, lo, step, at)?;
        // Close the solid where the box cuts it.
        let [nx, ny, nz] = dims;
        let skin = cell * 1e-3;
        geo::rows(&mut field, nx * ny, |z, layer| {
            for (i, v) in layer.iter_mut().enumerate() {
                let (x, y) = (i % nx, i / nx);
                if x == 0 || y == 0 || z == 0 || x == nx - 1 || y == ny - 1 || z == nz - 1 {
                    *v = v.max(skin);
                }
                if !v.is_finite() {
                    *v = 1.;
                }
            }
        });
        let mut g = Geo::net(&field, dims, lo, step);
        drop(field);
        if g.positions.is_empty() {
            self.note(at, "this solid is empty: its function must be negative inside; give box:[w,h,d] if it is small");
            return Ok(g);
        }
        // Slide each vertex onto the true surface and take its true slope.
        let e = f64::from(cell) * 0.35;
        let rows = self.vertices(&g, at, &mut |s, a| {
            let p = s.triple(&a[0], at)?;
            let (mut slope, mut total) = ([c(0.); 3], c(0.));
            for k in [[1., -1., -1.], [-1., -1., 1.], [-1., 1., -1.], [1., 1., 1.]] {
                let mut q = vec![];
                for a in 0..3 {
                    q.push(s.bin(Op::Add, p[a], c(k[a] * e), at)?);
                }
                let v = s.call(f, vec![V::Vec(q.into())], at)?;
                let v = s.num(&v, at)?;
                total = s.bin(Op::Add, total, v, at)?;
                for a in 0..3 {
                    let d = s.bin(Op::Mul, v, c(k[a]), at)?;
                    slope[a] = s.bin(Op::Add, slope[a], d, at)?;
                }
            }
            let mut out = slope.to_vec();
            out.push(total);
            Ok(out)
        })?;
        for (k, r) in rows.chunks_exact(4).enumerate() {
            let slope = geo::mul([r[0], r[1], r[2]], 1. / (4. * e as f32));
            let l = geo::dot(slope, slope).sqrt();
            if !(l.is_finite() && l > 1e-6) {
                continue;
            }
            let normal = geo::mul(slope, 1. / l);
            let p = g.positions[k];
            let edge = (0..3).find(|a| p[*a] - lo[*a] < step[*a] || hi[*a] - p[*a] < step[*a]);
            if let Some(a) = edge {
                // On the box's own wall the solid is cut flat.
                let mut wall = [0.; 3];
                wall[a] = if p[a] - lo[a] < step[a] { -1. } else { 1. };
                g.normals[k] = if (r[3] / 4.).abs() > cell { wall } else { normal };
                continue;
            }
            let d = (r[3] / 4. / l).clamp(-cell * 0.5, cell * 0.5);
            g.positions[k] = geo::sub(p, geo::mul(normal, d));
            g.normals[k] = normal;
            g.uvs[k] = [normal[0].atan2(normal[2]) * std::f32::consts::FRAC_1_PI * 0.5 + 0.5, normal[1] * 0.5 + 0.5];
        }
        Ok(g)
    }
    fn volume(&mut self, f: &V, o: &mut Options, at: u32) -> Result<Volume> {
        let mut cells = o.count(self, "n", 64, 160)?.max(8);
        if self.coarser(cells > MOVING_CELLS / 2) {
            cells = MOVING_CELLS / 2;
        }
        let strength = o.plain(self, "density", 1.)?.max(0.) as f32;
        let (lo, hi) = self.region(f, o, true, at)?;
        let size = geo::sub(hi, lo);
        let cell = size.iter().fold(0f32, |a, b| a.max(*b)) / cells as f32;
        let dims: [usize; 3] = std::array::from_fn(|a| (size[a] / cell).round().clamp(2., 256.) as usize);
        let step: P3 = std::array::from_fn(|a| size[a] / dims[a] as f32);
        let first = geo::add(lo, geo::mul(step, 0.5));
        let mut density = self.sample(f, dims, first, step, at)?;
        density.iter_mut().for_each(|v| *v = if v.is_finite() { (*v * strength).clamp(0., 1000.) } else { 0. });
        let by_place = |s: &mut Self, f: &V| {
            s.kernel(dims, at, &mut |s, i| {
                let mut p = vec![];
                for a in 0..3 {
                    let v = s.bin(Op::Mul, i[a], c(f64::from(step[a])), at)?;
                    p.push(s.bin(Op::Add, v, c(f64::from(first[a])), at)?);
                }
                let v = s.call(f, vec![V::Vec(p.into())], at)?;
                Ok(s.triple(&v, at)?.to_vec())
            })
        };
        let mut color = match o.take("color") {
            Some(f @ V::Fn(_)) => {
                by_place(self, &f)?.chunks_exact(3).map(|r| material::linear([r[0], r[1], r[2]].map(|v| v.min(1.)))).collect()
            }
            Some(v) => vec![material::linear(self.fixed(&v, at)?)],
            None => vec![[0.8; 3]],
        };
        let mut glow = 0.;
        match o.take("glow") {
            None => {}
            Some(V::N(v)) => glow = self.plain(&V::N(v), at)?.max(0.) as f32,
            // A colour of its own, everywhere or by place. The renderer keeps
            // one colour a cell: the light's for a flame, the smoke's for
            // smoke that glows a little.
            Some(v) => {
                let light: Vec<P3> = match &v {
                    V::Fn(_) => by_place(self, &v)?.chunks_exact(3).map(|r| [r[0], r[1], r[2]]).collect(),
                    _ => vec![self.fixed(&v, at)?],
                }.into_iter().map(|c: P3| material::linear(c.map(|v| if v.is_finite() { v.max(0.) } else { 0. }))).collect();
                let most = |c: &P3| c[0].max(c[1]).max(c[2]);
                let lit = |k: usize| density[k] > 0.;
                let peak = (0..density.len()).filter(|k| lit(*k)).map(|k| most(&light[k.min(light.len() - 1)])).fold(0., f32::max);
                if peak >= 0.5 {
                    glow = peak;
                    color = light.iter().map(|c| geo::mul(*c, 1. / peak)).collect();
                } else if peak > 0. {
                    let mean = |v: &[P3]| v.iter().map(most).sum::<f32>() / v.len() as f32;
                    glow = mean(&light) / mean(&color).max(0.02);
                }
            }
        }
        // The colour of a flame is the light it gives, taken as written.
        let dull = 1. - glow.min(1.);
        color.iter_mut().for_each(|c| *c = geo::add(geo::mul(*c, 1. - dull), geo::mul(material::cloudy(*c), dull)));
        let scatter = o.plain(self, "scatter", 0.2)?.clamp(-0.9, 0.9) as f32;
        Ok(Volume { min: lo, max: hi, dims, density, color, glow, scatter })
    }
}

struct Options {
    fields: Vec<(Rc<str>, V)>,
    at: u32,
}
impl Options {
    fn take(&mut self, name: &str) -> Option<V> {
        let k = self.fields.iter().position(|(n, _)| &**n == name)?;
        Some(self.fields.remove(k).1).filter(|v| !matches!(v, V::Nil))
    }
    fn any(&self, names: &[&str]) -> bool {
        self.fields.iter().any(|(n, v)| names.contains(&&**n) && !matches!(v, V::Nil))
    }
    fn plain(&mut self, run: &Run, name: &str, d: f64) -> Result<f64> {
        self.take(name).map_or(Ok(d), |v| run.plain(&v, self.at))
    }
    fn count(&mut self, run: &Run, name: &str, d: usize, top: usize) -> Result<usize> {
        self.take(name).map_or(Ok(d), |v| run.count_of(&v, self.at, top))
    }
    /// Anything left was a mistake.
    fn done(&self, run: &Run, own: &[&str]) -> Result<()> {
        let Some((name, _)) = self.fields.iter().find(|(_, v)| !matches!(v, V::Nil)) else { return Ok(()) };
        let mut all = own.to_vec();
        all.extend(["at", "rot", "size", "hide", "mat", "color", "glow", "shade"]);
        all.extend(FIELDS);
        run.err(self.at, format!("Unknown option {name}; use {}", all.join(", ")))
    }
}

/// At most 200 materials that stand for all of them, and which each uses.
fn palette(all: &[Material]) -> (Vec<Option<Material>>, Vec<u16>) {
    let parts = |m: &Material| -> [f32; 19] {
        [
            m.color[0], m.color[1], m.color[2], m.rough, m.metal, m.glow[0], m.glow[1], m.glow[2], m.glass, m.ior, m.coat,
            m.sheen, m.film, m.rainbow, m.wet, m.brushed, m.soft, m.opacity, m.hair,
        ]
    };
    let mut levels = 48f32;
    loop {
        let mut seen: HashMap<[i32; 19], u16> = HashMap::new();
        let (mut out, mut index) = (vec![], Vec::with_capacity(all.len()));
        let mut full = false;
        for m in all {
            let p = parts(m);
            // Steps even to the eye: finer in the dark, coarser in bright light.
            let key = std::array::from_fn(|k| match k {
                0..=2 => (p[k].max(0.).sqrt() * levels).round() as i32,
                5..=7 => ((1. + p[k] * 8.).ln() * levels * 0.4).round() as i32,
                12 => (p[k] / 1200. * levels * 4.).round() as i32,
                16 => ((1. + p[k] * 20.).ln() * levels * 0.5).round() as i32,
                _ => (p[k] * levels * 0.6).round() as i32,
            });
            let next = out.len() as u16;
            let id = *seen.entry(key).or_insert(next);
            if id == next {
                if out.len() >= 200 {
                    full = true;
                    break;
                }
                out.push(Some(*m));
            }
            index.push(id);
        }
        if !full {
            return (out, index);
        }
        levels *= 0.7;
    }
}

fn leaves(code: &[S]) -> bool {
    code.iter().any(|s| match s {
        S::Return(..) => true,
        S::If(_, a, b) => leaves(a) || leaves(b),
        S::Range { body, .. } | S::Each(_, _, body) => leaves(body),
        _ => false,
    })
}
fn knob_value(k: &Knob, timed: bool) -> V {
    match k {
        Knob::Number(v) => V::N(Num::C(*v, timed)),
        Knob::Color(s) => V::Vec(color(s).unwrap_or_default().map(|v| Num::C(f64::from(v), timed)).into()),
    }
}
fn color(s: &str) -> Option<P3> {
    let hex = s.strip_prefix('#')?;
    let wide: String = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.to_owned() };
    if wide.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(&wide, 16).ok()?;
    Some([16, 8, 0].map(|k| ((v >> k) & 255) as f32 / 255.))
}
fn kind(v: &V) -> &'static str {
    match v {
        V::N(_) => "a number",
        V::Vec(_) => "a vector",
        V::Str(_) => "text",
        V::List(_) => "a list",
        V::Rec(_) => "an object",
        V::Fn(_) | V::Built(_) => "a function",
        V::Shape(_) => "a shape",
        V::Sim(_) => "a simulation",
        V::Nil => "nothing",
    }
}
fn show(v: &V) -> String {
    match v {
        V::N(Num::C(v, _)) => format!("{}", (v * 1e4).round() / 1e4),
        V::Vec(a) => format!("[{}]", a.iter().map(|v| show(&V::N(*v))).collect::<Vec<_>>().join(", ")),
        V::Str(s) => s.to_string(),
        V::Rec(r) => format!("{{{}}}", r.iter().map(|(k, v)| format!("{k}: {}", show(v))).collect::<Vec<_>>().join(", ")),
        V::List(l) => format!("[{}]", l.iter().map(show).collect::<Vec<_>>().join(", ")),
        other => kind(other).to_owned(),
    }
}
fn names(env: &Env) -> Vec<String> {
    let mut out: Vec<String> = env.0.vars.borrow().iter().map(|(n, _)| n.to_string()).collect();
    if let Some(p) = &env.0.parent {
        out.extend(names(p));
    }
    out
}
fn nearest<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    let distance = |a: &str, b: &str| {
        let (a, b) = (a.to_lowercase(), b.to_lowercase());
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.chars().enumerate() {
            let mut last = row[0];
            row[0] = i + 1;
            for j in 0..b.len() {
                let up = row[j + 1];
                row[j + 1] = (up + 1).min(row[j] + 1).min(last + usize::from(x != b[j]));
                last = up;
            }
        }
        row[b.len()]
    };
    known.map(|k| (distance(name, k), k)).filter(|(d, k)| *d <= (k.len() / 3).clamp(1, 3)).min_by_key(|(d, _)| *d).map(|(_, k)| k)
}
