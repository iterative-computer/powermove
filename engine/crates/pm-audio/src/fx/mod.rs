//! Audio effect chains: a layer's `audioFx` (on its strip, after the clip's
//! gain and fades, like clip gain feeding a channel's inserts) and the open
//! composition's `audioFx` (the master bus, before the master limiter).
//!
//! Each entry has the shape of a picture effect (`{id, type, on, p}`, the
//! parameters channels keyed by name), so keys, expressions and the
//! property system address them as `<effect id>.<param>`. The definitions
//! are [`pm_fx_defs::audio`].
//!
//! # Determinism
//!
//! A chain's state carries from one render to the next when the next starts
//! where the last ended (playback, export, measurement); a render elsewhere
//! starts fresh, and a render that left voices waiting (playback retries it)
//! does not move the state on. Animated parameters are evaluated at
//! absolute multiples of [`BLOCK`] samples, so a playback from a point and
//! an export from it are the same samples whatever their render sizes.
//!
//! # Latency
//!
//! Effects that look ahead (the limiter, de-click) delay their output by
//! [`ChainPlan::latency`] samples. The mixer renders the chain's input that
//! much early, so the output lands on time and picture stays in sync.

pub mod biquad;
pub mod channel;
pub mod dynamics;
pub mod eq;
pub mod repair;
pub mod reverb;
pub mod voice;

use std::sync::Arc;

use pm_eval::node;
use pm_fx_defs::Definition;
pub use pm_fx_defs::audio as defs;
use pm_model::{Node, NodeKind};

/// Samples between evaluations of animated parameters, aligned to absolute
/// sample indexes.
pub const BLOCK: i64 = 128;
/// How long switching an effect on or off, or moving its mix, takes.
const WET_GLIDE_MS: f64 = 5.0;

/// Parameter values of one effect, by key (toggles are 1 or 0).
#[derive(Clone, Debug, PartialEq)]
pub struct Values {
    keys: Arc<[String]>,
    vals: Vec<f64>,
}

impl Values {
    pub fn defaults(def: &Definition) -> Values {
        let params: Vec<_> = def.params.iter().filter(|p| !p.is_reference()).collect();
        Values {
            keys: params.iter().map(|p| p.k.clone()).collect(),
            vals: params.iter().map(|p| number_of(&p.def)).collect(),
        }
    }

    pub fn get(&self, key: &str) -> f64 {
        self.keys
            .iter()
            .position(|k| k == key)
            .map_or(0.0, |i| self.vals[i])
    }

    pub fn flag(&self, key: &str) -> bool {
        self.get(key) > 0.5
    }

    pub fn set(&mut self, key: &str, v: f64) {
        if let Some(i) = self.keys.iter().position(|k| k == key) {
            self.vals[i] = v;
        }
    }

    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    fn index(&self, key: &str) -> Option<usize> {
        self.keys.iter().position(|k| k == key)
    }
}

fn number_of(v: &serde_json::Value) -> f64 {
    match v {
        serde_json::Value::Bool(b) => *b as u8 as f64,
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Eq,
    Compressor,
    Gate,
    Expander,
    DeEsser,
    Limiter,
    DeHum,
    DePlosive,
    DeClick,
    Reverb,
    Channel,
    Voice,
}

/// Whether an audio effect type reports gain reduction (its meter).
pub fn reduces_gain(type_id: &str) -> bool {
    Kind::of(type_id).is_some_and(Kind::reduces_gain)
}

impl Kind {
    pub fn of(type_id: &str) -> Option<Kind> {
        Some(match type_id {
            defs::EQ => Kind::Eq,
            defs::COMPRESSOR => Kind::Compressor,
            defs::GATE => Kind::Gate,
            defs::EXPANDER => Kind::Expander,
            defs::DEESSER => Kind::DeEsser,
            defs::LIMITER => Kind::Limiter,
            defs::DEHUM => Kind::DeHum,
            defs::DEPLOSIVE => Kind::DePlosive,
            defs::DECLICK => Kind::DeClick,
            defs::REVERB => Kind::Reverb,
            defs::CHANNEL => Kind::Channel,
            defs::VOICE => Kind::Voice,
            _ => return None,
        })
    }

    /// A dynamics effect: it reports the gain it takes off.
    pub fn reduces_gain(self) -> bool {
        matches!(
            self,
            Kind::Compressor | Kind::Gate | Kind::Expander | Kind::DeEsser | Kind::DePlosive | Kind::Limiter
        )
    }

    /// Samples the effect delays its output by at `rate`.
    pub fn latency(self, rate: f64) -> usize {
        match self {
            Kind::Limiter => dynamics::Limiter::new(0, rate).latency(),
            Kind::DeClick => repair::DeClick::new(0, rate).latency(),
            Kind::Voice => voice::Voice::latency_for(),
            _ => 0,
        }
    }
}

/// One effect of a chain, as the document has it.
#[derive(Clone, Debug)]
pub struct SlotPlan {
    pub id: String,
    pub kind: Kind,
    /// Index in the owner's `audioFx` array.
    pub index: usize,
    /// The static switch; `None` when it is animated.
    pub on: Option<bool>,
    /// Static values (animated parameters hold their channel's `v` until
    /// evaluated).
    pub values: Values,
    /// Indexes into `values` of animated parameters.
    pub animated: Vec<usize>,
    /// The layer whose sound keys the detector (compressor).
    pub sidechain: Option<String>,
}

/// An `audioFx` list as the mixer plays it.
#[derive(Clone, Debug, Default)]
pub struct ChainPlan {
    pub slots: Vec<SlotPlan>,
    /// Samples of delay at the project rate.
    pub latency: usize,
}

fn is_channel(n: Option<&Node>) -> bool {
    matches!(n.map(Node::kind), Some(NodeKind::Object(_))) && node::member(n, "v").is_some()
}

fn channel_animated(n: Option<&Node>) -> bool {
    is_channel(n)
        && (node::array(node::member(n, "kf")).is_some_and(|k| !k.is_empty())
            || node::truthy(node::member(n, "expr")))
}

/// A channel's (or a plain value's) static value.
fn static_value(n: Option<&Node>) -> Option<&Node> {
    if is_channel(n) { node::member(n, "v") } else { n }
}

fn as_number(n: Option<&Node>) -> Option<f64> {
    match n.map(Node::kind) {
        Some(NodeKind::Bool(b)) => Some(*b as u8 as f64),
        Some(NodeKind::Number(v)) if v.is_finite() => Some(*v),
        _ => None,
    }
}

impl ChainPlan {
    /// The chain of an `audioFx` member; `None` when it holds no effect the
    /// engine knows.
    pub fn from_node(fx: Option<&Node>, rate: u32) -> Option<ChainPlan> {
        let list = node::array(fx)?;
        let mut slots = Vec::new();
        for (index, entry) in list.iter().enumerate() {
            let entry = Some(entry);
            let ty = node::to_js_string(node::member(entry, "type")).to_string_lossy();
            let (Some(kind), Some(def)) = (Kind::of(&ty), defs::definition_of(&ty)) else {
                continue;
            };
            let id = node::to_js_string(node::member(entry, "id")).to_string_lossy();
            let on_node = node::member(entry, "on");
            let on = if channel_animated(on_node) {
                None
            } else {
                Some(!matches!(static_value(on_node).map(Node::kind), Some(NodeKind::Bool(false))))
            };
            let mut values = Values::defaults(&def);
            let mut animated = Vec::new();
            let p = node::member(entry, "p");
            for (i, key) in values.keys.clone().iter().enumerate() {
                let ch = node::member(p, key);
                if let Some(v) = as_number(static_value(ch)) {
                    values.vals[i] = v;
                }
                if channel_animated(ch) {
                    animated.push(i);
                }
            }
            // The key layer: a layer input (`inputs.sidechain.layerId`, as
            // the kernel stores layer parameters), else a plain id in `p`.
            let input = node::member(node::member(node::member(entry, "inputs"), "sidechain"), "layerId");
            let sidechain = node::string(input)
                .or_else(|| node::string(static_value(node::member(p, "sidechain"))))
                .map(|s| s.to_string_lossy())
                .filter(|s| !s.is_empty());
            slots.push(SlotPlan {
                id,
                kind,
                index,
                on,
                values,
                animated,
                sidechain,
            });
        }
        if slots.is_empty() {
            return None;
        }
        let latency = slots.iter().map(|s| s.kind.latency(rate as f64)).sum();
        Some(ChainPlan { slots, latency })
    }

    pub fn animated(&self) -> bool {
        self.slots.iter().any(|s| s.on.is_none() || !s.animated.is_empty())
    }

    /// The channel of the clip's media that a Channels effect picks (1-based
    /// in the document, 0-based here).
    pub fn source_channel(&self) -> Option<usize> {
        self.slots
            .iter()
            .filter(|s| s.kind == Kind::Channel && s.on != Some(false))
            .map(|s| s.values.get("source").round())
            .find(|&c| c >= 1.0)
            .map(|c| c as usize - 1)
    }

    /// Whether any effect is keyed by another layer.
    pub fn sidechains(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().filter_map(|s| s.sidechain.as_deref())
    }
}

#[derive(Clone, Debug)]
enum Proc {
    Eq(eq::Eq),
    Compressor(dynamics::Compressor),
    Gate(dynamics::Gate),
    Split(dynamics::SplitBand),
    Limiter(dynamics::Limiter),
    DeHum(repair::DeHum),
    DeClick(repair::DeClick),
    Reverb(Box<reverb::Reverb>),
    Channel(channel::Channel),
    Voice(Box<voice::Voice>),
}

impl Proc {
    fn new(kind: Kind, channels: usize, rate: f64) -> Proc {
        match kind {
            Kind::Eq => Proc::Eq(eq::Eq::new(channels)),
            Kind::Compressor => Proc::Compressor(dynamics::Compressor::new(channels)),
            Kind::Gate | Kind::Expander => Proc::Gate(dynamics::Gate::new()),
            Kind::DeEsser => Proc::Split(dynamics::SplitBand::deesser(channels)),
            Kind::DePlosive => Proc::Split(dynamics::SplitBand::deplosive(channels)),
            Kind::Limiter => Proc::Limiter(dynamics::Limiter::new(channels, rate)),
            Kind::DeHum => Proc::DeHum(repair::DeHum::new(channels)),
            Kind::DeClick => Proc::DeClick(repair::DeClick::new(channels, rate)),
            Kind::Reverb => Proc::Reverb(Box::new(reverb::Reverb::new(rate))),
            Kind::Channel => Proc::Channel(channel::Channel::default()),
            Kind::Voice => Proc::Voice(Box::new(voice::Voice::new(channels, rate))),
        }
    }

    fn configure(&mut self, v: &Values, rate: f64) {
        match self {
            Proc::Eq(p) => p.configure(v, rate),
            Proc::Compressor(p) => p.configure(v, rate),
            Proc::Gate(p) => p.configure(v, rate),
            Proc::Split(p) => p.configure(v, rate),
            Proc::Limiter(p) => p.configure(v, rate),
            Proc::DeHum(p) => p.configure(v, rate),
            Proc::DeClick(p) => p.configure(v, rate),
            Proc::Reverb(p) => p.configure(v, rate),
            Proc::Channel(p) => p.configure(v),
            Proc::Voice(p) => p.configure(v),
        }
    }

    /// Delays its output and handles its own bypass.
    fn delays(&self) -> bool {
        matches!(self, Proc::Limiter(_) | Proc::DeClick(_) | Proc::Voice(_))
    }

    fn reduction(&self) -> f32 {
        match self {
            Proc::Compressor(p) => p.reduction,
            Proc::Gate(p) => p.reduction,
            Proc::Split(p) => p.reduction,
            Proc::Limiter(p) => p.reduction,
            _ => 0.0,
        }
    }
}

#[derive(Clone, Debug)]
struct Slot {
    id: String,
    kind: Kind,
    proc: Proc,
    /// The values the processor was last configured with.
    values: Values,
    configured: bool,
    /// The dry/wet blend now (0 bypassed), gliding to its target.
    wet: f32,
    /// Index of the strip keying the detector.
    side: Option<usize>,
}

/// Gain reduction of one dynamics effect in the last render (dB, ≤ 0).
#[derive(Clone, Debug, PartialEq)]
pub struct Reduction {
    pub id: String,
    pub db: f32,
}

/// The running state of a chain.
#[derive(Clone, Debug)]
pub struct Chain {
    plan: Arc<ChainPlan>,
    slots: Vec<Slot>,
    channels: usize,
    rate: f64,
    /// Where the last committed render ended.
    next: Option<i64>,
    dry: Vec<Vec<f32>>,
    ramp: Vec<f32>,
}

/// Evaluates an animated parameter: (slot, key, master seconds) → value.
pub type Eval<'a> = dyn FnMut(&SlotPlan, &str, f64) -> f64 + 'a;

impl Chain {
    pub fn new(plan: Arc<ChainPlan>, channels: usize, rate: u32) -> Chain {
        let rate = rate as f64;
        let slots = plan
            .slots
            .iter()
            .map(|s| Slot {
                id: s.id.clone(),
                kind: s.kind,
                proc: Proc::new(s.kind, channels, rate),
                values: s.values.clone(),
                configured: false,
                wet: if s.on == Some(false) { 0.0 } else { initial_wet(s) },
                side: None,
            })
            .collect();
        Chain {
            plan,
            slots,
            channels,
            rate,
            next: None,
            dry: vec![vec![0.0; BLOCK as usize]; channels],
            ramp: vec![0.0; BLOCK as usize],
        }
    }

    /// A chain for a new revision that keeps the state of `old`'s effects
    /// with the same id and kind (a live edit must not restart a reverb's
    /// tail or a compressor's envelope).
    pub fn adopt(plan: Arc<ChainPlan>, channels: usize, rate: u32, old: Option<Chain>) -> Chain {
        let mut chain = Chain::new(plan, channels, rate);
        if let Some(mut old) = old.filter(|o| o.channels == channels && o.rate == rate as f64) {
            for slot in &mut chain.slots {
                if let Some(prev) = old.slots.iter_mut().find(|p| p.id == slot.id && p.kind == slot.kind) {
                    std::mem::swap(&mut slot.proc, &mut prev.proc);
                    slot.wet = prev.wet;
                    slot.configured = false;
                }
            }
            chain.next = old.next;
        }
        chain
    }

    pub fn plan(&self) -> &Arc<ChainPlan> {
        &self.plan
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Resolves each sidechain to a strip index.
    pub fn bind_sidechains(&mut self, strip_of: impl Fn(&str) -> Option<usize>) {
        for (slot, plan) in self.slots.iter_mut().zip(&self.plan.slots) {
            slot.side = plan.sidechain.as_deref().and_then(&strip_of);
        }
    }

    pub fn sidechain_strips(&self) -> impl Iterator<Item = usize> + '_ {
        self.slots.iter().filter_map(|s| s.side)
    }

    fn reset(&mut self) {
        for (slot, plan) in self.slots.iter_mut().zip(&self.plan.slots) {
            slot.proc = Proc::new(slot.kind, self.channels, self.rate);
            slot.configured = false;
            slot.wet = if plan.on == Some(false) { 0.0 } else { initial_wet(plan) };
        }
    }

    pub fn reductions(&self) -> Vec<Reduction> {
        self.slots
            .iter()
            .filter(|s| s.kind.reduces_gain())
            .map(|s| Reduction {
                id: s.id.clone(),
                db: s.proc.reduction(),
            })
            .collect()
    }

    /// Processes project samples `[start, start + frames)` of `buf` in place.
    /// `side[strip]` holds a sidechain strip's signal for the same samples
    /// (empty for strips that key nothing); `eval` evaluates
    /// an animated parameter; `commit` is false for a render playback will
    /// retry.
    pub fn process(
        &mut self,
        buf: &mut [Vec<f32>],
        start: i64,
        frames: usize,
        side: &[Vec<Vec<f32>>],
        eval: &mut Eval<'_>,
        commit: bool,
    ) {
        if buf.len() != self.channels {
            *self = Chain::new(self.plan.clone(), buf.len(), self.rate as u32);
        }
        if self.next != Some(start) {
            self.reset();
        }
        let glide = (1.0 - dynamics::coef(WET_GLIDE_MS, self.rate)) as f32;
        let end = start + frames as i64;
        let mut s = start;
        let plan = self.plan.clone();
        while s < end {
            let block = s.div_euclid(BLOCK) * BLOCK;
            let e = (block + BLOCK).min(end);
            let (i0, i1) = ((s - start) as usize, (e - start) as usize);
            let at = block as f64 / self.rate;
            for (slot, sp) in self.slots.iter_mut().zip(&plan.slots) {
                let mut values_changed = !slot.configured;
                if !sp.animated.is_empty() {
                    for &k in &sp.animated {
                        let v = eval(sp, &sp.values.keys[k], at);
                        if v.is_finite() && slot.values.vals[k] != v {
                            slot.values.vals[k] = v;
                            values_changed = true;
                        }
                    }
                }
                if values_changed {
                    slot.proc.configure(&slot.values, self.rate);
                    slot.configured = true;
                }
                let on = match sp.on {
                    Some(on) => on,
                    None => eval(sp, "$enabled", at) > 0.5,
                };
                let target = if on { wet_of(sp, &slot.values) } else { 0.0 };
                let n = i1 - i0;
                let mut flat = true;
                for r in &mut self.ramp[..n] {
                    if (slot.wet - target).abs() < 1e-4 {
                        slot.wet = target;
                    } else {
                        slot.wet += (target - slot.wet) * glide;
                        flat = false;
                    }
                    *r = slot.wet;
                }
                if slot.proc.delays() {
                    let ramp = &self.ramp[..n];
                    match &mut slot.proc {
                        Proc::Limiter(p) => p.run(buf, i0, i1, ramp),
                        Proc::DeClick(p) => p.run(buf, i0, i1, ramp),
                        Proc::Voice(p) => p.run(buf, i0, i1, ramp),
                        _ => unreachable!(),
                    }
                    continue;
                }
                if flat && slot.wet == 0.0 {
                    // Bypassed: the effect starts fresh when it comes back.
                    slot.proc = Proc::new(slot.kind, self.channels, self.rate);
                    slot.configured = false;
                    continue;
                }
                let blend = !(flat && slot.wet == 1.0);
                if blend {
                    for (d, b) in self.dry.iter_mut().zip(buf.iter()) {
                        d[..n].copy_from_slice(&b[i0..i1]);
                    }
                }
                let key = slot
                    .side
                    .and_then(|s| side.get(s))
                    .filter(|b| b.first().is_some_and(|c| c.len() >= i1))
                    .map(Vec::as_slice);
                match &mut slot.proc {
                    Proc::Eq(p) => p.run(buf, i0, i1),
                    Proc::Compressor(p) => p.run(buf, i0, i1, key),
                    Proc::Gate(p) => p.run(buf, i0, i1),
                    Proc::Split(p) => p.run(buf, i0, i1),
                    Proc::DeHum(p) => p.run(buf, i0, i1),
                    Proc::Reverb(p) => p.run(buf, i0, i1),
                    Proc::Channel(p) => p.run(buf, i0, i1),
                    Proc::Limiter(_) | Proc::DeClick(_) | Proc::Voice(_) => {}
                }
                if blend {
                    let ramp = &self.ramp[..n];
                    for (d, b) in self.dry.iter().zip(buf.iter_mut()) {
                        for ((y, &x), &w) in b[i0..i1].iter_mut().zip(&d[..n]).zip(ramp) {
                            *y = x + (*y - x) * w;
                        }
                    }
                }
            }
            s = e;
        }
        self.next = commit.then_some(end);
    }
}

/// How much of an effect is heard: its `mix`, Voice Enhance's `amount`.
fn wet_of(plan: &SlotPlan, values: &Values) -> f32 {
    let key = if plan.kind == Kind::Voice { "amount" } else { "mix" };
    if values.index(key).is_some() {
        (values.get(key).clamp(0.0, 100.0) / 100.0) as f32
    } else {
        1.0
    }
}

fn initial_wet(plan: &SlotPlan) -> f32 {
    wet_of(plan, &plan.values)
}

#[cfg(test)]
mod tests;
