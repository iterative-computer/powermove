//! Time slices of one frame's GPU work ([`crate::Renderer::set_slices`]).
//!
//! A frame records into one encoder and runs as one submission, which the
//! GPU cannot give way inside: whatever is submitted after it waits for all
//! of it. A renderer that draws behind interactive ones (a paused viewer's
//! settled picture) submits its frame in slices instead. At each slice
//! point (before a layer is resolved, before an effect pass) the passes
//! recorded so far are submitted once they are expected to cost the budget,
//! and the renderer waits for them before recording on, so one slice at
//! most is ever on the GPU. The commands and their order are the frame's
//! own: its pixels are those of the frame submitted whole.
//!
//! What this guarantees: OPPORTUNITIES to give way, at every slice point,
//! not a bound on how long the GPU is held. A unit (one layer's draws, one
//! effect pass) is never split: a slice of one unit takes what that unit
//! takes (26.8 ms has been measured for one effect pass of a real project,
//! more than three refreshes at 120 Hz). The budget only decides how many
//! units share a slice. The gate is asked with the slice's expected cost,
//! uncapped, so a unit known to be slow waits for a moment it fits (right
//! after a playing frame is submitted) as long as the gate holds it; the
//! gate's own bound decides when it goes anyway. Not sliced at all: the
//! vector cache's own submissions while a layer's shapes or SVG are
//! prepared, and everything after a slice has run away ([`RUNAWAY`]).
//!
//! `gate` is asked at every slice point and before each submission, with
//! what the submission is expected to cost: it may wait (for a moment the
//! GPU is free of interactive work) and says whether to stop. Once it says
//! so, the layers not yet resolved are left out and the frame ends as
//! [`crate::RenderError::Abandoned`]: what was recorded still runs (in
//! slices), so every cache that names GPU content stays true.
//!
//! Every frame, sliced or not, is also submitted in pieces when it records
//! more passes than the backend lets wait in one encoder ([`relieve`]): a
//! composition of a few hundred layers with blend modes or effects.

use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a slice point is about to record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// A layer: its source, and the passes resolving it.
    Draw = 0,
    /// One effect or transition pass.
    Effect = 1,
}

/// How long a slice is waited for before the frame goes on unsliced: a
/// program that runs away is the watchdog's to judge, at the frame's end.
const RUNAWAY: Duration = Duration::from_secs(2);
/// The most units one slice holds.
const AT_MOST: u32 = 256;
/// While a slice runs, the watchdog looks at its frames this often.
const WATCH_EVERY: Duration = Duration::from_millis(100);
/// The passes one submission holds at most. wgpu's Metal backend lets 4096
/// command buffers wait unsubmitted on a queue and loses the device at the
/// next one, and wgpu opens up to three for a pass (its own, the one that
/// readies its resources, and one for the copies recorded before the next
/// pass). At 256 passes a submission stays under a fifth of that, which
/// leaves room for one unit of any size met so far and for the other
/// renderers recording on the same queue.
const PASSES_AT_MOST: u64 = 256;

/// The passes recorded since the frame's encoder was last submitted, from
/// this thread's pass counts (`pm_perf`, counted by the vendored wgpu front
/// crate at every `begin_render_pass` and `begin_compute_pass`). Passes of
/// encoders submitted on their own in between count too: the frame is then
/// submitted a little early. A `pm-perf/noop` build counts nothing and
/// never submits for this reason.
#[derive(Default)]
pub(crate) struct Recorded {
    /// The thread's pass count when the encoder was new.
    since: u64,
    /// The frame's submissions so far.
    pieces: u32,
    /// [`crate::Renderer::set_on_piece`].
    pub(crate) on_piece: Option<OnPiece>,
}

/// Called when a piece of a frame was submitted, with how long submitting it
/// took (the GPU may start on it as that begins).
pub type OnPiece = Box<dyn Fn(Duration) + Send + Sync>;

impl Recorded {
    fn passes() -> u64 {
        pm_perf::read(pm_perf::Counter::RenderPasses)
            + pm_perf::read(pm_perf::Counter::ComputePasses)
    }

    /// The frame's encoder is new: it holds no pass.
    pub(crate) fn reset(&mut self) {
        self.since = Self::passes();
    }

    /// A frame starts.
    pub(crate) fn begin_frame(&mut self) {
        self.pieces = 0;
        self.reset();
    }

    /// A piece of the frame, not its last, was submitted from `started` on.
    pub(crate) fn piece_submitted(&mut self, started: Instant) {
        self.pieces += 1;
        if let Some(on_piece) = &self.on_piece {
            on_piece(started.elapsed());
        }
    }

    /// The end of the frame was submitted from `started` on: its last piece,
    /// or all of it.
    pub(crate) fn frame_submitted(&mut self, started: Instant) {
        if self.pieces > 0 {
            self.piece_submitted(started);
        }
    }

    /// Whether the encoder holds as many passes as one submission may.
    fn full(&mut self) -> bool {
        let now = Self::passes();
        // A renderer that moved to another thread reads that thread's
        // count: start over from it.
        if now < self.since {
            self.since = now;
        }
        now - self.since >= PASSES_AT_MOST
    }
}

/// Asked before a submission expected to take about the given time (zero:
/// nothing is submitted, only whether to go on). May wait; true: stop.
pub type Gate = Arc<dyn Fn(Duration) -> bool + Send + Sync>;

/// What the slices of the frames drawn so far cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SliceReport {
    /// Slices submitted before the frame's own last submission.
    pub slices: u32,
    /// The longest a slice took, submission to completion.
    pub worst: Duration,
    /// The longest a slice of a single unit took: what no slicing bounds.
    pub worst_unit: Duration,
    /// The gate said to stop during the last frame.
    pub stopped: bool,
    /// When the last frame reached its first slice point (its plan built)
    /// and when it first submitted.
    pub planned: Option<Instant>,
    pub first_submission: Option<Instant>,
    /// What the gate held the last frame's submissions back for, in all.
    pub held: Duration,
}

pub struct Slices {
    budget: Duration,
    gate: Gate,
    /// Microseconds a unit of each class costs, as measured: raised at
    /// once by a slower slice, lowered slowly by faster ones. What a slice
    /// is expected to take when it asks its gate.
    rates: [f64; 2],
    /// How many units of each class a slice holds: one more after a slice
    /// that took under half the budget, cut in proportion by one that took
    /// more than it. (Units cost unalike, a heavy layer among light ones:
    /// their mean says little about the next slice; what the last slices
    /// took says more.)
    limits: [u32; 2],
    /// The class and units recorded since the last submission.
    pending: Option<(Class, u32)>,
    runaway: bool,
    report: SliceReport,
}

impl Slices {
    /// Slices of about `budget` of GPU time each, admitted by `gate`.
    pub fn new(budget: Duration, gate: Gate) -> Self {
        // Until measured, a unit is taken to cost the budget: the first
        // slices are single units, and grow as they prove cheap.
        let unit = budget.as_secs_f64() * 1e6;
        Self {
            budget,
            gate,
            rates: [unit, unit],
            limits: [1, 1],
            pending: None,
            runaway: false,
            report: SliceReport::default(),
        }
    }

    /// A frame starts.
    pub(crate) fn begin_frame(&mut self) {
        self.pending = None;
        self.runaway = false;
        self.report.stopped = false;
        self.report.planned = None;
        self.report.first_submission = None;
        self.report.held = Duration::ZERO;
    }

    /// The gate of the next frames (a frame's own, set before it).
    pub fn set_gate(&mut self, gate: Gate) {
        self.gate = gate;
    }

    pub fn report(&self) -> SliceReport {
        self.report
    }

    /// Forgets what earlier frames cost (another document state).
    pub fn reset_report(&mut self) {
        self.report = SliceReport::default();
    }

    pub(crate) fn stopped(&self) -> bool {
        self.report.stopped
    }

    /// Whether what is recorded should run before a unit of `class` is.
    pub(crate) fn due(&self, class: Class) -> bool {
        let Some((pending, units)) = self.pending else {
            return false;
        };
        if self.runaway {
            return false;
        }
        // A slice is of one class, so each class's cost is measured alone.
        pending != class || units >= self.limits[class as usize]
    }

    /// A slice of `units` of `class` took `took`.
    fn learn(&mut self, class: Class, units: u32, took: Duration) {
        let measured = took.as_secs_f64() * 1e6 / f64::from(units);
        let rate = &mut self.rates[class as usize];
        *rate = measured.max(0.7 * *rate + 0.3 * measured);
        let limit = &mut self.limits[class as usize];
        if took > self.budget {
            let fits = f64::from(units) * self.budget.as_secs_f64() / took.as_secs_f64();
            *limit = (fits.floor() as u32).clamp(1, *limit);
        } else if took * 2 < self.budget && units >= *limit {
            *limit = (*limit + 1).min(AT_MOST);
        }
    }

    /// A unit of `class` is recorded next.
    pub(crate) fn note(&mut self, class: Class) {
        self.pending = match self.pending {
            Some((pending, units)) if pending == class => Some((class, units + 1)),
            _ => Some((class, 1)),
        };
    }

    /// A slice point: asks whether to go on, without submitting.
    pub(crate) fn ask(&mut self) {
        self.report.planned.get_or_insert_with(Instant::now);
        if !self.report.stopped {
            self.report.stopped = (self.gate)(Duration::ZERO);
        }
    }

    /// Before the recorded passes are submitted: the gate admits them.
    pub(crate) fn admit(&mut self) {
        let expected = self.pending.map_or(Duration::ZERO, |(class, units)| {
            Duration::from_secs_f64(f64::from(units) * self.rates[class as usize] / 1e6)
        });
        let asked = Instant::now();
        // A stopped frame still asks: what is left of it waits its turn too.
        // What it is expected to cost, uncapped: a unit known to be slow is
        // asked for at its cost, never at the budget's.
        self.report.stopped |= (self.gate)(expected.max(Duration::from_micros(1)));
        self.report.held += asked.elapsed();
        self.report
            .first_submission
            .get_or_insert_with(Instant::now);
    }

    /// The recorded passes were submitted as `index`: waits for them
    /// (`watch`: the watchdog looks at its frames meanwhile) and learns
    /// what they cost.
    pub(crate) fn submitted(
        &mut self,
        device: &wgpu::Device,
        index: wgpu::SubmissionIndex,
        mut watch: impl FnMut(),
    ) {
        let pending = self.pending.take();
        let started = Instant::now();
        loop {
            let done = device.poll(wgpu::PollType::Wait {
                submission_index: Some(index.clone()),
                timeout: Some(WATCH_EVERY),
            });
            if !matches!(done, Err(wgpu::PollError::Timeout)) {
                break;
            }
            watch();
            if started.elapsed() >= RUNAWAY {
                self.runaway = true;
                return;
            }
        }
        let took = started.elapsed();
        let Some((class, units)) = pending else {
            return;
        };
        self.report.slices += 1;
        self.report.worst = self.report.worst.max(took);
        if units == 1 {
            self.report.worst_unit = self.report.worst_unit.max(took);
        }
        self.learn(class, units, took);
    }
}

/// Submits the passes recorded so far and makes `encoder` the frame's next
/// one. `wait`: as a slice, admitted by its gate and waited for.
fn submit(
    effects: &mut crate::effects::Effects,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    label: &'static str,
    wait: bool,
) {
    let done = std::mem::replace(
        encoder,
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) }),
    );
    effects.recorded.reset();
    effects.uniforms.flush(queue);
    let Some(slices) = effects.slices.as_mut().filter(|_| wait) else {
        let done = done.finish();
        let started = Instant::now();
        queue.submit([done]);
        effects.recorded.piece_submitted(started);
        // Nothing waits for these passes; let the device retire the ones
        // that have finished.
        let _ = device.poll(wgpu::PollType::Poll);
        return;
    };
    slices.admit();
    let done = done.finish();
    let started = Instant::now();
    let index = queue.submit([done]);
    effects.recorded.piece_submitted(started);
    let watchdog = &mut effects.watchdog;
    slices.submitted(device, index, || {
        if watchdog.frames_in_flight() > 0 {
            watchdog.collect(device, queue, false);
        }
    });
}

/// Submits what `encoder` holds once that is as many passes as one
/// submission may hold ([`PASSES_AT_MOST`]), whatever the frame: called at
/// every slice point and before every compositor node. The commands and
/// their order stay the frame's own. A frame drawn in slices submits them
/// as a slice (through its gate, and waits) unless it has run away.
pub(crate) fn relieve(
    effects: &mut crate::effects::Effects,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
) {
    if !effects.recorded.full() {
        return;
    }
    let wait = effects.slices.as_ref().is_some_and(|s| !s.runaway);
    submit(
        effects,
        device,
        queue,
        encoder,
        "pm frame (pass limit)",
        wait,
    );
}

/// A slice point before a unit of `class` is recorded into `encoder`: what
/// is recorded so far is submitted and waited for when the unit would take
/// the slice past its budget. False: the frame is giving way, and a layer
/// not yet resolved is left out.
pub(crate) fn point(
    effects: &mut crate::effects::Effects,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    class: Class,
) -> bool {
    let Some(slices) = effects.slices.as_mut() else {
        relieve(effects, device, queue, encoder);
        return true;
    };
    slices.ask();
    if slices.due(class) {
        submit(effects, device, queue, encoder, "pm frame (slice)", true);
    } else {
        relieve(effects, device, queue, encoder);
    }
    let slices = effects.slices.as_mut().expect("checked above");
    if slices.stopped() && class == Class::Draw {
        return false;
    }
    slices.note(class);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_perf::Counter;

    #[test]
    fn an_encoder_is_full_at_the_pass_limit() {
        if !pm_perf::ENABLED {
            return;
        }
        let mut recorded = Recorded::default();
        recorded.reset();
        pm_perf::add(Counter::RenderPasses, PASSES_AT_MOST - 1);
        assert!(!recorded.full());
        pm_perf::bump(Counter::ComputePasses);
        assert!(recorded.full());
        recorded.reset();
        assert!(!recorded.full());
    }

    /// A renderer used on another thread reads that thread's count, which
    /// may be lower than the one it started from.
    #[test]
    fn a_count_from_another_thread_starts_over() {
        if !pm_perf::ENABLED {
            return;
        }
        pm_perf::add(Counter::RenderPasses, 10 * PASSES_AT_MOST);
        let mut recorded = Recorded::default();
        recorded.reset();
        std::thread::spawn(move || {
            assert!(!recorded.full());
            pm_perf::add(Counter::RenderPasses, PASSES_AT_MOST);
            assert!(recorded.full());
        })
        .join()
        .unwrap();
    }

    fn slices(budget_ms: u64) -> Slices {
        Slices::new(Duration::from_millis(budget_ms), Arc::new(|_| false))
    }

    /// A unit that took longer than a slice's budget is asked for at what
    /// it took, not at the budget: its gate can hold it for a moment it
    /// fits.
    #[test]
    fn a_slow_unit_is_asked_for_at_its_cost() {
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let mut s = Slices::new(
            Duration::from_millis(6),
            Arc::new(move |expected| {
                seen.lock().unwrap().push(expected);
                false
            }),
        );
        s.learn(Class::Effect, 1, Duration::from_micros(26_800));
        s.note(Class::Effect);
        s.admit();
        let last = *asked.lock().unwrap().last().unwrap();
        assert!(last >= Duration::from_micros(26_800), "asked at {last:?}");
    }

    /// A slice holds one class of units, as many as the last slices showed
    /// to fit: one more after a slice under half the budget, cut in
    /// proportion after one over it.
    #[test]
    fn a_slice_holds_what_the_last_ones_showed_to_fit() {
        let mut s = slices(8);
        let ms = Duration::from_millis;
        assert!(!s.due(Class::Draw), "nothing recorded");
        s.note(Class::Draw);
        assert!(
            s.due(Class::Draw),
            "one unit a slice until slices prove cheap"
        );
        assert!(s.due(Class::Effect), "another class is another slice");
        s.learn(Class::Draw, 1, ms(1));
        s.learn(Class::Draw, 2, ms(2));
        assert_eq!(
            s.limits[Class::Draw as usize],
            3,
            "cheap slices grow by one"
        );
        s.note(Class::Draw);
        assert!(!s.due(Class::Draw), "two of three");
        s.note(Class::Draw);
        assert!(s.due(Class::Draw), "the fourth is the next slice's");
        s.limits[Class::Draw as usize] = 12;
        s.learn(Class::Draw, 12, ms(32));
        assert_eq!(
            s.limits[Class::Draw as usize],
            3,
            "a slice four times over its budget holds a quarter next"
        );
        s.learn(Class::Draw, 3, ms(6));
        assert_eq!(
            s.limits[Class::Draw as usize],
            3,
            "within its budget: as it is"
        );
        assert_eq!(
            s.limits[Class::Effect as usize],
            1,
            "each class by its own slices"
        );
    }
}
