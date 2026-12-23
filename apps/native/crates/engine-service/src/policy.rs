//! Frame identities are local to a viewer; document ids never recycle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output {
    pub width: u32,
    pub height: u32,
    pub display: u32,
    pub headroom: f64,
    /// `width`×`height` is a visible window of a larger canvas (a viewer
    /// zoomed past its pane). `None`: the whole composition.
    pub crop: Option<Crop>,
}
/// The drawable's place on the whole composition canvas, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub canvas_width: u32,
    pub canvas_height: u32,
}
impl Output {
    /// At Fit, the shell's rounded drawable can be one pixel smaller than
    /// the whole canvas. Only a crop beyond that rounding is zoomed.
    pub(crate) fn is_zoomed(self) -> bool {
        self.crop.is_some_and(|crop| {
            crop.x != 0
                || crop.y != 0
                || crop.canvas_width.abs_diff(self.width) > 1
                || crop.canvas_height.abs_diff(self.height) > 1
        })
    }
    /// This output drawn into a `width`×`height` drawable. A crop keeps its
    /// place on the canvas, scaled with the drawable, and stays inside it.
    pub fn resized(self, width: u32, height: u32) -> Output {
        if (width, height) == (self.width, self.height) || width == 0 || height == 0 {
            return self;
        }
        let sx = f64::from(width) / f64::from(self.width);
        let sy = f64::from(height) / f64::from(self.height);
        let scaled = |v: u32, s: f64| (f64::from(v) * s).round() as u32;
        Output {
            width,
            height,
            crop: self.crop.map(|c| {
                let (x, y) = (scaled(c.x, sx), scaled(c.y, sy));
                Crop {
                    x,
                    y,
                    canvas_width: scaled(c.canvas_width, sx).max(x + width),
                    canvas_height: scaled(c.canvas_height, sy).max(y + height),
                }
            }),
            ..self
        }
    }
    pub fn validate(self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.width > 0 && self.height > 0 && self.width <= 16384 && self.height <= 16384,
            "invalid output size"
        );
        if let Some(c) = self.crop {
            anyhow::ensure!(
                c.x.checked_add(self.width)
                    .is_some_and(|r| r <= c.canvas_width)
                    && c.y
                        .checked_add(self.height)
                        .is_some_and(|b| b <= c.canvas_height),
                "crop outside its canvas"
            );
        }
        anyhow::ensure!(
            self.headroom.is_finite() && self.headroom >= 1.,
            "invalid EDR headroom"
        );
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub generation: u64,
    pub doc_id: u64,
    pub revision: u64,
    pub sequence: u64,
}
/// What a viewer frame is for. Paused frames are exact; the others may trade
/// accuracy for their deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Moment {
    #[default]
    Paused,
    /// Paused while dragging: video may stand in until its exact frame lands.
    Scrub,
    Playing,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheKey {
    pub content: u64,
    pub revision: u64,
    pub time: i64,
    pub width: u32,
    pub height: u32,
    pub crop: Option<Crop>,
    pub moment: Moment,
    /// The render scale (`FrameSpec::scale`, bits): with the crop, the
    /// request's composition density and origin.
    pub scale: u64,
    /// The resampler the frame was drawn with.
    pub sampling: pm_render::sampling::Sampling,
    /// The final picture (`FrameSpec::final_picture`), not its preview at
    /// the same size.
    pub finished: bool,
    pub studio_preview: crate::studio::Preview,
    /// `ViewCamera::key` of the pane's camera.
    pub studio_view: u64,
    /// Interactive focused group hash (0 when none).
    pub focus_group: u64,
    pub point_edit_layer: u64,
    /// What the frame read besides its document, as observed when it was
    /// drawn: its media files' stamps and the override wrappers answering.
    pub inputs: u64,
    /// The view's output tone it was drawn for (a digest of it).
    pub tone: u64,
    /// The font registry generation it was drawn with.
    pub fonts: Option<u64>,
    /// The resources (contributed definitions) generation it was drawn with.
    pub resources: u64,
}
impl CacheKey {
    /// Same rendered scene content regardless of viewer zoom/pan output
    /// geometry (`width`, `height`, `crop`, `scale`). Whole-composition
    /// surfaces stay valid under this key and serve any zoomed/panned crop
    /// directly in the display pass without re-rendering.
    pub fn same_scene_content(self, other: Self) -> bool {
        self.content == other.content
            && self.revision == other.revision
            && self.inputs == other.inputs
            && self.tone == other.tone
            && self.fonts == other.fonts
            && self.resources == other.resources
            && self.studio_preview == other.studio_preview
            && self.studio_view == other.studio_view
            && self.focus_group == other.focus_group
            && self.point_edit_layer == other.point_edit_layer
    }
    pub fn same_content(self, other: Self) -> bool {
        self.same_scene_content(other)
            && self.width == other.width
            && self.height == other.height
            && self.crop == other.crop
    }
}

/// The viewer's render resolution (Auto, Full, ½, ¼ in the viewer chrome).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Quality {
    #[default]
    Auto,
    Full,
    Half,
    Quarter,
}
/// Motion only. Changing the trace grid discards temporal history, so hold
/// each step through warm-up, isolated stalls and brief changes in workload.
#[derive(Default)]
pub(crate) struct StudioAuto {
    doc: u64,
    comp: String,
    size: (u32, u32),
    step: usize,
    epoch: u64,
    last_completed: f64,
    warm: bool,
    recent_ms: [f64; 4],
    cheap: u8,
}

impl StudioAuto {
    const SCALES: [f64; 7] = [1., 5. / 6., 0.75, 2. / 3., 0.5, 0.375, 0.25];

    fn change(&mut self, step: usize) {
        self.step = step;
        self.epoch = self.epoch.wrapping_add(1);
        self.last_completed = 0.;
        self.warm = false;
        self.recent_ms = [0.; 4];
        self.cheap = 0;
    }

    pub fn motion(&mut self, doc: u64, comp: &str, size: (u32, u32)) -> (f64, u64) {
        if self.doc != doc || self.comp != comp || self.size != size {
            self.doc = doc;
            self.comp = comp.to_owned();
            self.size = size;
            // Initial budget from 1600 × 900 playback. Measured headroom
            // can bring even a large viewer back to native resolution.
            let pixels = f64::from(size.0) * f64::from(size.1);
            self.change(Self::SCALES.iter().position(|s| pixels * s * s <= 1_440_001.)
                .unwrap_or(Self::SCALES.len() - 1));
        }
        (Self::SCALES[self.step], self.epoch)
    }

    pub fn completed(&mut self, epoch: u64, start: f64, end: f64) {
        // Playback can queue multiple frames. Count overlapping time once.
        // When paced by the display, exclude any idle gap before this frame.
        if epoch != self.epoch || !start.is_finite() || !end.is_finite()
            || end <= start || end <= self.last_completed
        {
            return;
        }
        let ms = (end - start.max(self.last_completed)) * 1000.;
        self.last_completed = end;
        self.record(ms);
    }

    fn record(&mut self, ms: f64) {
        if !self.warm {
            self.warm = true;
            return;
        }
        self.recent_ms.rotate_left(1);
        self.recent_ms[3] = ms;
        // The third slowest time preserves the three-of-four debounce and
        // ignores up to two startup stalls when predicting a new grid.
        let mut ordered = self.recent_ms;
        ordered.sort_unstable_by(f64::total_cmp);
        let sustained = ordered[1];
        let budget = 1000. / 30.;
        if sustained > budget && self.step + 1 < Self::SCALES.len() {
            // When even the next grid is likely to miss, avoid paying for
            // several scaler rebuilds and history resets in the same drag.
            // Assume cost scales with pixel count. A fixed overhead makes
            // this optimistic, so follow-up measurements can still correct it.
            let current = Self::SCALES[self.step];
            let mut target = self.step + 1;
            while target + 1 < Self::SCALES.len()
                && sustained * (Self::SCALES[target] / current).powi(2) > budget
            {
                target += 1;
            }
            self.change(target);
        } else if self.step > 0 {
            let ratio = Self::SCALES[self.step - 1] / Self::SCALES[self.step];
            // Allow margin for presentation and non-linear tracing costs.
            self.cheap = if ms * ratio * ratio < 28. { self.cheap.saturating_add(1) } else { 0 };
        }
    }

    /// A larger MetalFX grid can take hundreds of milliseconds to create.
    /// Upgrade at a break in motion only. Start the next run with a fresh
    /// timing window, so its startup costs cannot trigger a downgrade.
    pub fn rest(&mut self) {
        let upgrade = self.cheap >= 24 && self.step > 0;
        self.change(self.step - usize::from(upgrade));
    }

    /// Record when a non-interactive high-res preview flight retired on the GPU
    /// so interactive frames queued behind it do not count its wait as theirs.
    pub fn note_busy_until(&mut self, end: f64) {
        if end.is_finite() && end > self.last_completed {
            self.last_completed = end;
        }
    }
}

/// The resolution Auto drags at when an exact frame is slower than a refresh.
pub const AUTO_FLOOR: f64 = 0.5;
/// Half resolution costs about a quarter of the fill, so a reduced frame this
/// far under a refresh predicts a full-resolution frame inside it.
const UNDER: f64 = 0.2;
/// Where a slow drag goes when half resolution is still slow.
pub const AUTO_DRAG_FLOOR: f64 = 0.25;
/// A dragged frame at [`AUTO_FLOOR`] slower than this many refreshes drags at
/// [`AUTO_DRAG_FLOOR`] (a heavy project: extension layers, glows at 6K); one
/// at the lower floor under half a refresh goes back to [`AUTO_FLOOR`].
const SLOW_REDUCED: f64 = 2.;

/// A dragged playhead waits this long without moving before its frame is
/// drawn again exact (After Effects' adaptive resolution).
pub const SCRUB_SETTLE_SECONDS: f64 = 0.1;
/// How long a paused picture has been on screen, its viewer asking for
/// nothing newer, before its settled picture is asked for
/// (`FrameSpec::final_picture`, drawn by `crate::settle`): a click through
/// the timeline or a held arrow key never starts one.
pub const SETTLE_IDLE_SECONDS: f64 = 0.3;
/// Pause after 3D camera orbit/zoom before launching a high-res preview pass,
/// long enough to re-position fingers on a trackpad between swipes.
pub const CAMERA_SETTLE_IDLE_SECONDS: f64 = 0.5;
/// The GPU time a slice of a settled picture is sized to: how many units
/// (layers, effect passes) share a slice. Not a bound: a single unit takes
/// what it takes (see `pm_render::slices`).
pub const SETTLE_SLICE_SECONDS: f64 = 0.006;
/// The longest a slice waits for the worker's pictures (a viewer being
/// drawn, a playing viewer's next frame) at one slice point: past it the
/// slice goes, so another viewer playing or being dragged never keeps a
/// paused one from settling (it may then delay one of the playing frames).
pub const SETTLE_HOLD_SECONDS: f64 = 0.05;

/// A drag that went back to full and was slow again at once (a full frame
/// that just misses its refresh, a reduced one far under it) needs this many
/// quick reduced frames in a row before full again, doubling with each such
/// return up to [`MOST_QUICK_STILLS`]: Auto otherwise flips between full and
/// half every few frames, and every flip converts the clips' frames again.
const QUICK_STILLS: u32 = 8;
const MOST_QUICK_STILLS: u32 = 32;
/// The resolutions Auto plays at, highest first. GPU work grows with the
/// pixels, so three quarters costs little over half of Full's.
pub const PLAY_SCALES: [f64; 3] = [1., 0.75, AUTO_FLOOR];
/// Auto plays lower once a stage (the CPU encoding frames, or the GPU drawing
/// them) is this many content frames behind real time. One frame puts it at
/// most one behind, however long it took: a stall (a program compiled, a
/// large still decoded) is not the pace.
const BEHIND_PLAYS: f64 = 3.;
/// A stage that just misses takes seconds to be that far behind and drops a
/// frame now and then on the way: when this many of the last [`QUICK_PLAYS`]
/// frames took longer than they show, one frame behind is enough.
const MISSING_PLAYS: u32 = 16;
/// The first frames of a run of playback (after a play, a pause or a seek)
/// open media and fill caches: they say nothing about the pace, and are not
/// judged; nor are the first ones at a new resolution, which fill its caches.
/// A run starts when a playing frame comes this long after the last.
const WARMING_PLAYS: u32 = 4;
const NEW_RUN_S: f64 = 0.5;
/// A resolution fits when both stages take less than this share of a content
/// frame. Playback goes back up when, of the last [`QUICK_PLAYS`] reduced
/// frames (about a second), [`FITTING_PLAYS`] would fit at a higher one: one
/// cheap frame does not flip it back, one dear frame does not hold it down.
const PLAY_FITS: f64 = 0.8;
const QUICK_PLAYS: u32 = 24;
const FITTING_PLAYS: u32 = 18;
/// The GPU can cost far more than the pixels say at a higher resolution (a
/// large picture sampled whole, where a smaller copy did below). What it cost
/// is measured over this many frames after each change of resolution, and
/// forgotten by this share a frame: a climb that failed is tried again once
/// the content may have changed, sooner the less it missed by.
const MEASURED_PLAYS: u32 = 8;
const FORGOTTEN: f64 = 1. / 256.;
/// A lower resolution that leaves the CPU with more than this share of its
/// work does not help a CPU that is behind.
const CPU_HELPED: f64 = 0.85;

/// What a playing frame took of each stage (ms): the render thread, without
/// its waits for a drawable, and the GPU. The next frame is encoded while the
/// GPU draws this one, so playback keeps up when each fits a content frame,
/// whatever their sum.
#[derive(Clone, Copy, Debug)]
pub struct PlayCost {
    pub cpu_ms: f64,
    pub gpu_ms: f64,
}

/// Auto's playback resolution, from what each stage sustains.
#[derive(Debug, Clone)]
struct AutoPlay {
    /// Index in [`PLAY_SCALES`].
    level: usize,
    /// How far each stage has fallen behind real time (ms).
    behind: [f64; 2],
    /// Which of the last frames took each stage longer than they show (one
    /// bit each, newest lowest).
    missed: [u32; 2],
    /// The CPU's running mean cost at each resolution, once played (ms).
    cpu_at: [Option<f64>; PLAY_SCALES.len()],
    /// What a frame costs the GPU at each resolution, against the lowest.
    gpu_at: [f64; PLAY_SCALES.len()],
    /// The GPU's running mean cost at this resolution (ms), and the last
    /// resolution with its own, until they are compared.
    gpu_mean: Option<f64>,
    left: Option<(usize, f64)>,
    /// Of the last frames at this resolution (one bit each, newest lowest),
    /// which would have fit at each higher one, and how many there are.
    fitting: [u32; PLAY_SCALES.len()],
    plays: u32,
    warming: u32,
    last: Option<f64>,
}
impl Default for AutoPlay {
    fn default() -> Self {
        Self {
            level: 0,
            behind: [0.; 2],
            missed: [0; 2],
            cpu_at: Default::default(),
            gpu_at: PLAY_SCALES.map(by_pixels),
            gpu_mean: None,
            left: None,
            fitting: Default::default(),
            plays: 0,
            warming: 0,
            last: None,
        }
    }
}
/// What a frame's pixels cost at `scale`, against the lowest resolution.
fn by_pixels(scale: f64) -> f64 {
    (scale / AUTO_FLOOR).powi(2)
}
impl AutoPlay {
    /// What a frame that cost `cost` here would cost each stage at `level`.
    /// The GPU's work grows with the pixels or, once seen, by more; the CPU's
    /// is what it was seen to be there.
    fn cost_at(&self, level: usize, cost: PlayCost) -> PlayCost {
        let cpu = self.cpu_at[level]
            .zip(self.cpu_at[self.level].filter(|ms| *ms > 0.))
            .map_or(1., |(there, here)| there / here);
        PlayCost {
            cpu_ms: cost.cpu_ms * cpu,
            gpu_ms: cost.gpu_ms * self.gpu_at[level] / self.gpu_at[self.level],
        }
    }
    /// Compares the GPU's cost at this resolution with the one left for it.
    fn measure(&mut self) {
        let Some(((left, before), here)) = self.left.take().zip(self.gpu_mean) else {
            return;
        };
        let (high, low, times) = if left < self.level {
            (left, self.level, before / here.max(0.1))
        } else {
            (self.level, left, here / before.max(0.1))
        };
        let pixels = by_pixels(PLAY_SCALES[high]) / by_pixels(PLAY_SCALES[low]);
        self.gpu_at[high] = self.gpu_at[low] * times.max(pixels);
        // What is higher still costs no less than its pixels above this one.
        for level in (0..high).rev() {
            let pixels = by_pixels(PLAY_SCALES[level]) / by_pixels(PLAY_SCALES[high]);
            self.gpu_at[level] = self.gpu_at[level].max(self.gpu_at[high] * pixels);
        }
    }
    fn go(&mut self, level: usize) {
        self.measure();
        self.left = self.gpu_mean.take().map(|ms| (self.level, ms));
        self.level = level;
        (self.behind, self.missed) = ([0.; 2], [0; 2]);
        self.fitting = [0; PLAY_SCALES.len()];
        self.plays = 0;
        self.warming = WARMING_PLAYS;
    }
    /// A stage does not keep up: far behind, or behind at a steady miss.
    fn slow(&self, stage: usize, frame_ms: f64) -> bool {
        let steady = self.missed[stage].count_ones() >= MISSING_PLAYS;
        self.behind[stage] >= if steady { 1. } else { BEHIND_PLAYS } * frame_ms
    }
    /// The resolution to go to for a stage that is behind, if one helps.
    fn relief(&self, cost: PlayCost, frame_ms: f64) -> Option<usize> {
        let lower = self.level + 1..PLAY_SCALES.len();
        if self.slow(1, frame_ms) {
            return lower
                .clone()
                .find(|l| self.cost_at(*l, cost).gpu_ms < PLAY_FITS * frame_ms)
                .or(lower.last());
        }
        // The CPU: only to a resolution not seen to leave it as it is; when
        // this one does, back to the highest the GPU keeps up with.
        let here = self.cpu_at[self.level]?;
        lower
            .into_iter()
            .find(|l| self.cpu_at[*l].is_none_or(|there| there < CPU_HELPED * here))
            .or_else(|| {
                (0..self.level).find(|l| {
                    self.cpu_at[*l].is_some_and(|there| here >= CPU_HELPED * there)
                        && self.cost_at(*l, cost).gpu_ms < PLAY_FITS * frame_ms
                })
            })
    }
    fn record(&mut self, cost: PlayCost, frame_ms: f64, at_s: f64) {
        if self
            .last
            .is_none_or(|last| !(at_s - last).is_finite() || at_s - last > NEW_RUN_S)
        {
            self.warming = WARMING_PLAYS;
            (self.behind, self.missed) = ([0.; 2], [0; 2]);
            // Another place, perhaps: what it costs there is not known.
            self.gpu_at = PLAY_SCALES.map(by_pixels);
            (self.gpu_mean, self.left) = (None, None);
        }
        self.last = Some(at_s);
        if self.warming > 0 {
            self.warming -= 1;
            return;
        }
        let mean = &mut self.cpu_at[self.level];
        *mean = Some(mean.map_or(cost.cpu_ms, |ms| ms + (cost.cpu_ms - ms) / 8.));
        self.gpu_mean = Some(
            self.gpu_mean
                .map_or(cost.gpu_ms, |ms| ms + (cost.gpu_ms - ms) / 4.),
        );
        let mask = (1u32 << QUICK_PLAYS) - 1;
        for (stage, took) in [cost.cpu_ms, cost.gpu_ms].into_iter().enumerate() {
            let behind = &mut self.behind[stage];
            *behind = (*behind + (took - frame_ms).min(frame_ms)).max(0.);
            self.missed[stage] = ((self.missed[stage] << 1) | u32::from(took > frame_ms)) & mask;
        }
        if self.slow(0, frame_ms) || self.slow(1, frame_ms) {
            match self.relief(cost, frame_ms) {
                Some(level) => self.go(level),
                // Nowhere helps: the frames that miss are dropped.
                None => (self.behind, self.missed) = ([0.; 2], [0; 2]),
            }
            return;
        }
        for level in 0..self.level {
            let there = self.cost_at(level, cost);
            let fits = there.cpu_ms.max(there.gpu_ms) < PLAY_FITS * frame_ms;
            self.fitting[level] = ((self.fitting[level] << 1) | u32::from(fits)) & mask;
        }
        self.plays = (self.plays + 1).min(QUICK_PLAYS);
        if self.plays == MEASURED_PLAYS {
            self.measure();
        }
        for (at, scale) in self.gpu_at.iter_mut().zip(PLAY_SCALES) {
            *at += (by_pixels(scale) - *at) * FORGOTTEN;
        }
        if self.plays >= QUICK_PLAYS
            && let Some(level) =
                (0..self.level).find(|l| self.fitting[*l].count_ones() >= FITTING_PLAYS)
        {
            self.go(level);
        }
    }
}

/// Auto's adaptive resolution (After Effects' Adaptive Resolution). While the
/// playhead is dragged, a full-resolution still that took longer than a
/// refresh puts the dragged frames at [`AUTO_FLOOR`] until an exact frame fits
/// a refresh again. While playing, a stage that keeps falling behind real time
/// puts playback at the highest of [`PLAY_SCALES`] it can keep up with.
/// Stopped frames are always full resolution in Auto, and a fixed quality is
/// always what it says.
#[derive(Debug, Clone, Default)]
pub struct AutoQuality {
    slow_stills: bool,
    /// Dragged frames are slow at half resolution too: they drag at
    /// [`AUTO_DRAG_FLOOR`].
    slower_stills: bool,
    /// Quick reduced drag frames in a row, and how many bring a drag back to
    /// full (one, until a drag is slow again just after coming back).
    quick_stills: u32,
    stills_needed: u32,
    /// The last reduced drag frame brought it back to full.
    came_back: bool,
    play: AutoPlay,
}
impl AutoQuality {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    /// A paused or dragged frame drawn at `scale` took `cost_ms` against a
    /// refresh of `interval_ms`. A full one over the refresh is slow; a
    /// reduced one far enough under it predicts a full one inside it.
    pub fn record_still(&mut self, cost_ms: f64, interval_ms: f64, scale: f64) {
        if !cost_ms.is_finite() || !interval_ms.is_finite() || interval_ms <= 0. {
            return;
        }
        let needed = self.stills_needed.max(1);
        if scale >= 1. {
            self.slow_stills = cost_ms > interval_ms;
            // A slow full frame (a paused one between two drags) says nothing
            // about half: the next drag starts where the last one had to go,
            // instead of drawing at half first and converting every clip's
            // frames again on the way down (a 200 ms gap at each drag's start).
            // Only a full frame inside the refresh forgets it.
            if !self.slow_stills {
                self.slower_stills = false;
            }
            self.quick_stills = 0;
            if self.slow_stills && self.came_back {
                // Slow again at once: the next way back takes a run.
                self.stills_needed = (needed * QUICK_STILLS).min(MOST_QUICK_STILLS);
            } else if !self.slow_stills {
                self.stills_needed = 1;
            }
            self.came_back = false;
        } else if scale >= AUTO_FLOOR {
            if cost_ms < UNDER * interval_ms {
                self.quick_stills += 1;
                if self.quick_stills >= needed {
                    self.slow_stills = false;
                    self.came_back = true;
                    self.quick_stills = 0;
                }
            } else {
                self.quick_stills = 0;
            }
            self.slower_stills = cost_ms > SLOW_REDUCED * interval_ms;
        } else if cost_ms < 0.5 * interval_ms {
            self.slower_stills = false;
        }
    }
    /// Elapsed work on a cancelled frame is a lower bound. It can lower
    /// interactive quality, but it cannot tell us a higher scale will fit.
    pub(crate) fn record_interrupted(&mut self, cost_ms: f64, interval_ms: f64, scale: f64) {
        if scale >= 1. && cost_ms > interval_ms {
            self.record_still(cost_ms, interval_ms, scale);
        } else if scale == AUTO_FLOOR && cost_ms > SLOW_REDUCED * interval_ms {
            self.slow_stills = true;
            self.slower_stills = true;
            self.quick_stills = 0;
        }
    }
    /// A playing frame drawn at `scale` took `cost` of its content frame of
    /// `frame_ms`; drawn at `at_s` (seconds). One drawn at a resolution Auto
    /// has left since (or never chose: a fixed quality) is not judged.
    pub fn record_play(&mut self, cost: PlayCost, frame_ms: f64, scale: f64, at_s: f64) {
        let valid = |ms: f64| ms.is_finite() && ms >= 0.;
        if valid(cost.cpu_ms)
            && valid(cost.gpu_ms)
            && frame_ms.is_finite()
            && frame_ms > 0.
            && scale.min(1.) == PLAY_SCALES[self.play.level]
        {
            self.play.record(cost, frame_ms, at_s);
        }
    }
}
impl Quality {
    /// Render scale for this frame. Auto is exact except for a slow drag or
    /// slow playback.
    pub fn scale(self, auto: &AutoQuality, moment: Moment) -> f64 {
        match self {
            Self::Auto if moment == Moment::Scrub && auto.slow_stills && auto.slower_stills => {
                AUTO_DRAG_FLOOR
            }
            Self::Auto if moment == Moment::Scrub && auto.slow_stills => AUTO_FLOOR,
            Self::Auto if moment == Moment::Playing => PLAY_SCALES[auto.play.level],
            Self::Auto | Self::Full => 1.,
            Self::Half => 0.5,
            Self::Quarter => 0.25,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_auto_ignores_warmup_outliers_and_old_completions() {
        let mut auto = StudioAuto::default();
        let motion = |a: &mut StudioAuto| a.motion(1, "main", (1920, 1080));
        let (initial, epoch) = motion(&mut auto);
        assert_eq!(initial, 5. / 6.);
        for ms in [600., 50., 32., 32., 32., 32., 34., 28., 34.] {
            auto.record(ms);
            assert_eq!(motion(&mut auto).0, initial);
        }
        auto.record(35.);
        assert_eq!(motion(&mut auto).0, 0.75);
        for _ in 0..40 {
            auto.completed(epoch, 1., 1.1);
        }
        assert_eq!(motion(&mut auto).0, 0.75);
        assert_eq!(auto.motion(1, "other", (1920, 1080)).0, initial);
        assert_eq!(auto.motion(1, "other", (714, 402)).0, 1.);
    }

    #[test]
    fn studio_auto_skips_unaffordable_grids_without_counting_startup_stalls() {
        let mut auto = StudioAuto::default();
        let motion = |a: &mut StudioAuto| a.motion(1, "main", (1920, 1080));
        let (_, epoch) = motion(&mut auto);
        for ms in [600., 92., 26., 95., 90.] {
            auto.record(ms);
        }
        // At 90ms for 1600×900, 1280×720 would still cost about 58ms.
        // 960×540 fits. Skip directly there with just one history reset.
        assert_eq!(motion(&mut auto), (0.5, epoch + 1));
        auto.record(900.);
        for _ in 0..30 { auto.record(32.); }
        assert_eq!(motion(&mut auto), (0.5, epoch + 1));
        auto.motion(2, "second", (1920, 1080));
        for ms in [900., 500., 400., 34.] { auto.record(ms); }
        assert_eq!(auto.motion(2, "second", (1920, 1080)).0, 0.75);
    }

    #[test]
    fn studio_auto_counts_queued_gpu_time_once() {
        let mut auto = StudioAuto::default();
        let motion = |a: &mut StudioAuto| a.motion(1, "main", (1920, 1080));
        let (initial, epoch) = motion(&mut auto);
        for i in 0..40 {
            let end = 1. + f64::from(i) * 0.026;
            auto.completed(epoch, end - 0.078, end);
        }
        assert_eq!(motion(&mut auto).0, initial);
        // Idle gaps, stale completions and invalid samples can't force a change.
        for i in 0..10 {
            let end = 4. + f64::from(i);
            auto.completed(epoch, end - 0.026, end);
            auto.completed(epoch, end - 0.09, end - 0.01);
            auto.completed(epoch, end, f64::NAN);
        }
        assert_eq!(motion(&mut auto).0, initial);
        for i in 0..4 {
            let end = 16. + f64::from(i) * 0.04;
            auto.completed(epoch, end - 0.12, end);
        }
        assert!(motion(&mut auto).0 < initial);
    }

    #[test]
    fn studio_auto_has_a_floor_and_recovers_only_with_sustained_headroom() {
        let mut auto = StudioAuto::default();
        let motion = |a: &mut StudioAuto| a.motion(1, "main", (1280, 720));
        for _ in 0..50 {
            motion(&mut auto);
            auto.record(90.);
        }
        let (floor, _) = motion(&mut auto);
        assert_eq!(floor, 0.25);
        for _ in 0..23 {
            auto.record(10.);
        }
        assert_eq!(motion(&mut auto).0, floor);
        for _ in 0..300 {
            auto.record(10.);
        }
        assert_eq!(motion(&mut auto).0, floor, "never resize upwards mid-shot");
        auto.rest();
        assert_eq!(motion(&mut auto).0, 0.375);
        for _ in 0..5 {
            for _ in 0..25 {
                auto.record(10.);
            }
            auto.rest();
        }
        assert_eq!(motion(&mut auto).0, 1.);
    }

    /// Playback in Auto goes to half resolution only after frames keep
    /// missing their content frame, comes back only after a run of cheap
    /// reduced frames, and never touches a stop or a fixed quality.
    /// A drag on a heavy project: full is slow, so half; half is still over
    /// two refreshes, so a quarter; a quarter well under a refresh goes back
    /// to half, and a full frame inside a refresh back to full.
    #[test]
    fn a_slow_drag_goes_to_a_quarter_and_back() {
        let refresh = 1000. / 60.;
        let mut auto = AutoQuality::default();
        let drag = |a: &AutoQuality| Quality::Auto.scale(a, Moment::Scrub);
        auto.record_still(80., refresh, 1.);
        assert_eq!(drag(&auto), AUTO_FLOOR);
        auto.record_still(109., refresh, AUTO_FLOOR);
        assert_eq!(drag(&auto), AUTO_DRAG_FLOOR);
        assert_eq!(
            Quality::Auto.scale(&auto, Moment::Playing),
            1.,
            "playback untouched"
        );
        auto.record_still(12., refresh, AUTO_DRAG_FLOOR);
        assert_eq!(drag(&auto), AUTO_DRAG_FLOOR, "not yet under half a refresh");
        auto.record_still(6., refresh, AUTO_DRAG_FLOOR);
        assert_eq!(drag(&auto), AUTO_FLOOR);
        auto.record_still(10., refresh, 1.);
        assert_eq!(drag(&auto), 1.);
        assert_eq!(
            Quality::Half.scale(&auto, Moment::Scrub),
            0.5,
            "a fixed quality stays"
        );
    }
    /// A drag that had to go to a quarter, then a pause whose full frames
    /// are slow: the next drag starts at a quarter, not at half and down
    /// again (each change of scale converts the clips' frames again). A full
    /// frame inside the refresh starts the next drag at full.
    #[test]
    fn the_next_drag_starts_where_the_last_one_had_to_go() {
        let refresh = 1000. / 60.;
        let mut auto = AutoQuality::default();
        let drag = |a: &AutoQuality| Quality::Auto.scale(a, Moment::Scrub);
        auto.record_still(80., refresh, 1.);
        auto.record_still(40., refresh, AUTO_FLOOR);
        assert_eq!(drag(&auto), AUTO_DRAG_FLOOR);
        // Paused between drags: full frames, still slow.
        auto.record_still(70., refresh, 1.);
        auto.record_still(65., refresh, 1.);
        assert_eq!(
            drag(&auto),
            AUTO_DRAG_FLOOR,
            "the next drag starts at a quarter"
        );
        auto.record_still(10., refresh, 1.);
        assert_eq!(drag(&auto), 1., "a full frame inside the refresh");
    }
    /// Auto playing 24 fps content: `(cpu, gpu)` is what Full costs.
    struct Playing {
        auto: AutoQuality,
        at: f64,
        /// The CPU's share of work that shrinks with the resolution.
        cpu_scales: bool,
    }
    const FRAME: f64 = 1000. / 24.;
    impl Playing {
        fn new(cpu_scales: bool) -> Self {
            let (auto, at) = (AutoQuality::default(), 0.);
            Self {
                auto,
                at,
                cpu_scales,
            }
        }
        fn scale(&self) -> f64 {
            Quality::Auto.scale(&self.auto, Moment::Playing)
        }
        fn play(&mut self, frames: u32, cpu: f64, gpu: f64) -> f64 {
            for _ in 0..frames {
                let s = self.scale();
                let cost = PlayCost {
                    cpu_ms: if self.cpu_scales { cpu * s } else { cpu },
                    gpu_ms: gpu * s * s,
                };
                self.at += FRAME / 1000.;
                self.auto.record_play(cost, FRAME, s, self.at);
            }
            self.scale()
        }
    }
    /// The stages overlap: 30 ms of CPU and 35 ms of GPU keep 24 fps at Full
    /// though each frame takes 65 ms from start to end.
    #[test]
    fn stages_that_each_fit_the_frame_play_at_full() {
        assert_eq!(Playing::new(false).play(500, 30., 35.), 1.);
    }
    /// A GPU that misses by a few percent is played lower within a second or
    /// so, not after seconds of dropping a frame now and then; one that misses
    /// half the time and makes it up keeps up.
    #[test]
    fn a_gpu_that_just_misses_is_reduced_soon() {
        let mut p = Playing::new(false);
        let frames = (1..240).find(|_| p.play(1, 20., 44.) < 1.).unwrap();
        assert!((16..=30).contains(&frames), "after {frames} frames");
        assert_eq!(p.play(240, 20., 44.), 0.75, "and stays there");
        let mut p = Playing::new(false);
        for _ in 0..200 {
            p.play(1, 20., 45.);
            assert_eq!(p.play(1, 20., 38.), 1., "the queue absorbs it");
        }
        // A stall, then a pace that fits.
        p.play(1, 20., 400.);
        assert_eq!(p.play(240, 20., 40.), 1.);
    }
    /// A run's first frames (media opening, caches filling) and a spike the
    /// queue absorbs do not reduce playback; a GPU that stays behind does, to
    /// the highest resolution that fits, at once when it is far behind.
    #[test]
    fn a_gpu_that_stays_behind_plays_at_the_highest_resolution_that_fits() {
        let mut p = Playing::new(false);
        assert_eq!(
            p.play(WARMING_PLAYS, 20., 400.),
            1.,
            "a start is not the pace"
        );
        assert_eq!(p.play(1, 500., 80.), 1., "a stall");
        assert_eq!(p.play(10, 20., 20.), 1.);
        assert_eq!(p.play(2, 20., 80.), 1., "a spike");
        assert_eq!(p.play(10, 20., 20.), 1.);
        // 55 ms at Full: 31 at three quarters fits 0.8 of 41.7.
        assert_eq!(p.play(20, 20., 55.), 0.75);
        assert_eq!(p.play(200, 20., 55.), 0.75, "and stays there");
        // 100 ms: 56 at three quarters, 25 at half.
        assert_eq!(p.play(20 + WARMING_PLAYS, 20., 100.), AUTO_FLOOR);
        assert_eq!(p.play(200, 20., 100.), AUTO_FLOOR);
        assert_eq!(
            Quality::Auto.scale(&p.auto, Moment::Paused),
            1.,
            "a stop is exact"
        );
        assert_eq!(
            Quality::Auto.scale(&p.auto, Moment::Scrub),
            1.,
            "drags keep their rule"
        );
        for fixed in [Quality::Full, Quality::Half, Quality::Quarter] {
            let fresh = fixed.scale(&AutoQuality::default(), Moment::Playing);
            assert_eq!(fixed.scale(&p.auto, Moment::Playing), fresh, "{fixed:?}");
        }
        // Lighter content goes back up after about a second of it, straight
        // to the highest resolution that fits.
        assert_eq!(p.play(WARMING_PLAYS + 10, 20., 20.), AUTO_FLOOR);
        assert_eq!(p.play(QUICK_PLAYS, 20., 20.), 1.);
        // From Full, far behind at once: straight to half.
        let mut p = Playing::new(false);
        assert_eq!(p.play(WARMING_PLAYS + 3, 20., 120.), AUTO_FLOOR);
    }
    /// Full costs the GPU fifty times half (a large picture's own pixels, not
    /// a smaller copy's): playback tries it once, and again only after a
    /// while; once the picture has gone it returns within that while.
    #[test]
    fn a_climb_that_costs_more_than_its_pixels_is_not_repeated_at_once() {
        let mut p = Playing::new(false);
        let mut play = |frames: u32, full: f64, reduced: f64| {
            let mut climbs = 0;
            for _ in 0..frames {
                let before = p.scale();
                let gpu = if before == 1. {
                    full
                } else {
                    reduced / before.powi(2)
                };
                climbs += u32::from(p.play(1, 1., gpu) > before);
            }
            (climbs, p.scale())
        };
        let (climbs, _) = play(24 * 10, 60., 1.2);
        assert!((1..=4).contains(&climbs), "{climbs} climbs in ten seconds");
        assert_eq!(play(24 * 20, 5., 1.2).1, 1.);
    }
    /// A CPU that a lower resolution does not help goes back to Full and
    /// stays there; one it helps stays reduced without going up and down.
    #[test]
    fn a_cpu_that_stays_behind_is_reduced_only_when_it_helps() {
        let mut p = Playing::new(false);
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..400 {
            seen.insert((p.play(1, 60., 5.) * 100.) as u32);
        }
        assert_eq!(p.play(200, 60., 5.), 1.);
        assert!(seen.len() > 1, "a lower resolution was tried");
        let mut p = Playing::new(true);
        p.play(100, 50., 5.);
        for _ in 0..300 {
            assert_eq!(p.play(1, 50., 5.), 0.75, "37 ms keeps up");
        }
    }
    #[test]
    fn a_slow_still_drags_at_half_and_stops_exact() {
        let mut auto = AutoQuality::default();
        assert_eq!(Quality::Auto.scale(&auto, Moment::Scrub), 1.);
        auto.record_still(41., 16.67, 1.);
        assert_eq!(Quality::Auto.scale(&auto, Moment::Scrub), AUTO_FLOOR);
        auto.record_still(12., 16.67, AUTO_FLOOR);
        assert_eq!(
            Quality::Auto.scale(&auto, Moment::Scrub),
            AUTO_FLOOR,
            "still slow at half"
        );
        assert_eq!(
            Quality::Auto.scale(&auto, Moment::Paused),
            1.,
            "a stop is exact"
        );
        assert_eq!(
            Quality::Full.scale(&auto, Moment::Scrub),
            1.,
            "Full means full"
        );
        assert_eq!(
            Quality::Auto.scale(&auto, Moment::Playing),
            1.,
            "a slow drag does not reduce playback"
        );
        auto.record_still(9., 16.67, 1.);
        assert_eq!(
            Quality::Auto.scale(&auto, Moment::Scrub),
            1.,
            "a cheap place drags exact"
        );
        // One slow still (a first frame compiling its programs) costs one
        // reduced drag frame: that one is cheap enough to go back to full.
        auto.record_still(300., 16.67, 1.);
        auto.record_still(0.8, 16.67, AUTO_FLOOR);
        assert_eq!(Quality::Auto.scale(&auto, Moment::Scrub), 1.);
    }

    /// A drag whose full frames just miss the refresh and whose reduced ones
    /// are far under it does not flip between full and half every few
    /// frames: slow again right after coming back, it stays reduced for a run
    /// of quick frames (longer each time), and a full frame that fits the
    /// refresh makes one quick frame enough again.
    #[test]
    fn a_drag_does_not_flip_between_full_and_half() {
        let refresh = 1000. / 120.;
        let mut auto = AutoQuality::default();
        let drag = |a: &AutoQuality| Quality::Auto.scale(a, Moment::Scrub);
        auto.record_still(12., refresh, 1.);
        assert_eq!(drag(&auto), AUTO_FLOOR);
        auto.record_still(1., refresh, AUTO_FLOOR);
        assert_eq!(
            drag(&auto),
            1.,
            "an isolated slow frame costs one reduced frame"
        );
        auto.record_still(12., refresh, 1.);
        assert_eq!(drag(&auto), AUTO_FLOOR, "slow again at once");
        for _ in 0..QUICK_STILLS - 1 {
            auto.record_still(1., refresh, AUTO_FLOOR);
            assert_eq!(drag(&auto), AUTO_FLOOR, "a run of quick frames first");
        }
        auto.record_still(1., refresh, AUTO_FLOOR);
        assert_eq!(drag(&auto), 1.);
        auto.record_still(12., refresh, 1.);
        for _ in 0..MOST_QUICK_STILLS - 1 {
            auto.record_still(1., refresh, AUTO_FLOOR);
        }
        assert_eq!(drag(&auto), AUTO_FLOOR, "longer the second time");
        auto.record_still(1., refresh, AUTO_FLOOR);
        assert_eq!(drag(&auto), 1.);
        auto.record_still(5., refresh, 1.);
        assert_eq!(drag(&auto), 1., "a full frame inside the refresh");
        auto.record_still(12., refresh, 1.);
        auto.record_still(1., refresh, AUTO_FLOOR);
        assert_eq!(drag(&auto), 1., "and one quick frame is enough again");
    }

    #[test]
    fn auto_plays_at_full_resolution_however_slow_and_fixed_qualities_stay_fixed() {
        let mut auto = AutoQuality::default();
        // A slow place: drags are reduced, playback and stops are exact.
        auto.record_still(90., 16.67, 1.);
        assert_eq!(Quality::Auto.scale(&auto, Moment::Scrub), AUTO_FLOOR);
        assert_eq!(Quality::Auto.scale(&auto, Moment::Playing), 1.);
        assert_eq!(Quality::Auto.scale(&auto, Moment::Paused), 1.);
        assert_eq!(Quality::Half.scale(&auto, Moment::Paused), 0.5);
        assert_eq!(Quality::Half.scale(&auto, Moment::Playing), 0.5);
        assert_eq!(Quality::Quarter.scale(&auto, Moment::Playing), 0.25);
        assert_eq!(Quality::Full.scale(&auto, Moment::Scrub), 1.);
    }

    #[test]
    fn studio_auto_ignores_gpu_wait_behind_a_retiring_high_res_preview() {
        let mut auto = StudioAuto::default();
        let (scale0, epoch) = auto.motion(1, "Scenes", (1526, 927));
        // Warm up with one fast interactive frame.
        auto.completed(epoch, 1.000, 1.015);
        // Simulate a retiring high-res preview occupying the GPU until t=2.000,
        // while subsequent live frames started queueing on CPU at t=1.600.
        auto.note_busy_until(2.000);
        auto.completed(epoch, 1.600, 2.016);
        auto.completed(epoch, 1.620, 2.032);
        auto.completed(epoch, 1.640, 2.048);
        auto.completed(epoch, 1.660, 2.064);
        let (scale1, _) = auto.motion(1, "Scenes", (1526, 927));
        assert_eq!(
            scale1, scale0,
            "interactive scale must not drop because a retiring high-res preview occupied the GPU"
        );
    }

    #[test]
    fn a_crop_must_lie_on_its_canvas() {
        let output = |x, width| Output {
            width,
            height: 100,
            display: 0,
            headroom: 1.,
            crop: Some(Crop {
                x,
                y: 0,
                canvas_width: 400,
                canvas_height: 100,
            }),
        };
        assert!(output(300, 100).validate().is_ok());
        assert!(output(301, 100).validate().is_err());
        assert!(output(u32::MAX, 100).validate().is_err());
    }
}
