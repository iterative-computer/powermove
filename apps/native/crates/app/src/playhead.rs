//! The timeline playhead's CALayers, driven by the display link (S3: no GPUI
//! repaint while playing): pm-design's `playhead` (v1's accent hairline with
//! a `panel` halo so it reads over strips of any hue, under a pin resting on
//! the foot of the ruler, as the paused timeline draws it).
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CALayer, CAShapeLayer};
use std::time::Instant;

pub(crate) fn colour(rgb: u32, alpha: f64) -> impl std::ops::Deref<Target = CGColor> {
    let c = |s: u32| ((rgb >> s) & 255) as f64 / 255.;
    CGColor::new_srgb(c(16), c(8), c(0), alpha)
}

type Rect = gpui::Bounds<gpui::Pixels>;

pub(crate) struct EasingOverlay {
    pub popup: Rect,
    pub button: Option<Rect>,
    pub line: Option<Rect>,
}

// GPUI reports window points down from the top. Core Animation counts up.
fn layer_rect(rect: Rect, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(f64::from(rect.left()), height - f64::from(rect.bottom())),
        NSSize::new(f64::from(rect.size.width), f64::from(rect.size.height)),
    )
}

/// What the playback loop draws above GPUI, in one layer so that an open
/// colour picker (GPUI's own drawing) is never crossed by it.
pub struct Overlay {
    layer: Retained<CALayer>,
    cut: (Vec<(Rect, f32)>, NSRect),
}
impl Overlay {
    pub fn new(parent: &AnyObject) -> Self {
        let layer = CALayer::new();
        unsafe {
            let _: () = objc2::msg_send![parent, addSublayer: &*layer];
        }
        Self { layer, cut: Default::default() }
    }
    pub fn layer(&self) -> &AnyObject {
        &self.layer
    }
    /// Leaves `covers` (window points, each with its corners' radius) clear.
    pub fn uncover(&mut self, covers: &[(Rect, f32)], window: NSRect) {
        if self.cut.0 == covers && (covers.is_empty() || self.cut.1 == window) {
            return;
        }
        self.cut = (covers.to_vec(), window);
        if covers.is_empty() {
            unsafe { self.layer.setMask(None) };
            return;
        }
        let (mask, path) = (CAShapeLayer::new(), CGMutablePath::new());
        unsafe {
            self.layer.setFrame(window);
            mask.setFrame(self.layer.bounds());
            CGMutablePath::add_rect(Some(&path), std::ptr::null(), self.layer.bounds());
            for (cover, radius) in covers {
                let hole = layer_rect(*cover, window.size.height);
                // As round as the hole allows: a rounded path panics on more.
                let radius = f64::from(*radius).min(hole.size.width / 2.).min(hole.size.height / 2.);
                CGMutablePath::add_rounded_rect(Some(&path), std::ptr::null(), hole, radius, radius);
            }
            mask.setFillRule(objc2_quartz_core::kCAFillRuleEvenOdd);
            mask.setPath(Some(&path));
            self.layer.setMask(Some(&mask));
        }
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        self.layer.removeFromSuperlayer();
    }
}

pub struct Playhead {
    tracks: Retained<CALayer>,
    easing: Retained<CALayer>,
    cutout: Option<(Rect, Option<Rect>, NSRect)>,
    line: Retained<AnyObject>,
    head: Retained<CAShapeLayer>,
    /// The graph's values on the head: a dot and a readout per curve.
    marks: Vec<(Retained<AnyObject>, Retained<AnyObject>)>,
    shown: Vec<pm_panel_timeline::graph_render::Mark>,
}
impl Playhead {
    /// `line` is the shared playhead layer.
    pub fn new(parent: &AnyObject, line: Retained<AnyObject>) -> Self {
        let head = CAShapeLayer::new();
        let tracks = CALayer::new();
        let easing = CALayer::new();
        easing.setHidden(true);
        unsafe {
            let _: () = objc2::msg_send![parent, addSublayer: &*tracks];
            let _: () = objc2::msg_send![&*tracks, addSublayer: &*line];
            let _: () = objc2::msg_send![&*line, addSublayer: &*head];
            let _: () = objc2::msg_send![parent, addSublayer: &*easing];
        }
        let path = pin_path(
            pm_design::Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default())
                .playhead()
                .head as f64,
        );
        head.setPath(Some(&*path));
        head.setLineWidth(1.);
        Self {
            tracks,
            easing,
            cutout: None,
            line,
            head,
            marks: vec![],
            shown: vec![],
        }
    }
    /// Colours and the pin follow the timeline's tokens (a theme, a look's
    /// `materials.playhead` or an appearance change), as the paused head.
    pub fn style(&self, t: &pm_design::Tokens, scale: f64) {
        self.easing.setBackgroundColor(Some(&colour(t.colors.accent, 1.)));
        self.easing.setContentsScale(scale);
        let p = t.playhead();
        self.head.setPath(Some(&*pin_path(p.head as f64)));
        let accent = colour(p.color, 1.);
        let panel = colour(p.halo.0, 1.);
        unsafe {
            let _: () = objc2::msg_send![&*self.line, setBackgroundColor: &*accent];
            let _: () = objc2::msg_send![&*self.line, setShadowColor: &*panel];
            let _: () = objc2::msg_send![&*self.line, setShadowOpacity: p.halo.1];
            let _: () = objc2::msg_send![&*self.line, setShadowRadius: t.metrics.border as f64];
            let _: () = objc2::msg_send![&*self.line, setShadowOffset: NSSize::new(0., 0.)];
        }
        self.head.setFillColor(Some(&accent));
        self.head.setStrokeColor(None);
        self.head.setContentsScale(scale);
    }

    /// Mask the timeline needle under the popup so only the graph's own
    /// needle shows there. The mask stays fixed until popup geometry changes.
    pub(crate) fn place_easing(&mut self, overlay: Option<EasingOverlay>, window: NSRect) {
        let Some(overlay) = overlay else {
            if self.cutout.take().is_some() {
                unsafe { self.tracks.setMask(None) };
                self.easing.setHidden(true);
            }
            return;
        };
        let height = window.size.height;
        let key = (overlay.popup, overlay.button, window);
        if self.cutout != Some(key) {
            let mask = CAShapeLayer::new();
            self.tracks.setFrame(window);
            mask.setFrame(self.tracks.bounds());
            let path = CGMutablePath::new();
            unsafe {
                CGMutablePath::add_rect(Some(&path), std::ptr::null(), self.tracks.bounds());
                for rect in [Some(overlay.popup), overlay.button].into_iter().flatten() {
                    CGMutablePath::add_rect(Some(&path), std::ptr::null(), layer_rect(rect, height));
                }
                mask.setFillRule(objc2_quartz_core::kCAFillRuleEvenOdd);
                mask.setPath(Some(&path));
                self.tracks.setMask(Some(&mask));
            }
            self.cutout = Some(key);
        }
        if let Some(line) = overlay.line {
            self.easing.setFrame(layer_rect(line, height));
        }
        self.easing.setHidden(overlay.line.is_none());
    }
    /// Place the line and pin exactly where the paused timeline draws them.
    pub fn place(
        &mut self,
        x: f64,
        bottom: f64,
        tall: f64,
        ruler: f64,
        t: &pm_design::Tokens,
    ) {
        let (line, pin) = flipped(&t.playhead(), x, bottom, ruler, tall);
        unsafe {
            let _: () = objc2::msg_send![&*self.line, setFrame: NSRect::new(
                NSPoint::new(line[0], line[1]), NSSize::new(line[2], line[3]))];
        }
        self.head.setFrame(NSRect::new(NSPoint::new(pin[0], pin[1]), NSSize::new(pin[2], pin[3])));
    }

    /// The Value Graph's readouts on the head (v1 drawGraphTime): a 6 pt dot
    /// on each curve in its ink and its value right of the head, in the
    /// smallest type with tabular digits. `marks` are in window points (y
    /// down); `height` is the parent's, whose layers count y up.
    pub fn marks(
        &mut self,
        marks: &[pm_panel_timeline::graph_render::Mark],
        height: f64,
        scale: f64,
        t: &pm_design::Tokens,
    ) {
        if marks == self.shown.as_slice() {
            return;
        }
        if marks.is_empty() {
            return self.clear_marks();
        }
        let size = t.typography.minimum as f64;
        let tall = (size * t.typography.dense_leading as f64).ceil();
        while self.marks.len() < marks.len() {
            let parent: *mut AnyObject = unsafe { objc2::msg_send![&*self.line, superlayer] };
            let Some(parent) = (unsafe { parent.as_ref() }) else {
                return;
            };
            let dot: Retained<AnyObject> =
                unsafe { Retained::from_raw(objc2::msg_send![objc2::class!(CALayer), new]) }.unwrap();
            let text: Retained<AnyObject> =
                unsafe { Retained::from_raw(objc2::msg_send![objc2::class!(CATextLayer), new]) }
                    .unwrap();
            let font = objc2_app_kit::NSFont::monospacedDigitSystemFontOfSize_weight(
                size,
                unsafe { objc2_app_kit::NSFontWeightMedium },
            );
            // CATextLayer.font is a CFTypeRef; NSFont is toll-free bridged to CTFont.
            let font_ref = Retained::as_ptr(&font) as *const std::ffi::c_void;
            unsafe {
                let _: () = objc2::msg_send![&*dot, setCornerRadius: 3f64];
                let _: () = objc2::msg_send![&*text, setFont: font_ref];
                let _: () = objc2::msg_send![&*text, setFontSize: size];
                let _: () = objc2::msg_send![&*text, setAlignmentMode: objc2_quartz_core::kCAAlignmentLeft];
                let _: () = objc2::msg_send![parent, addSublayer: &*dot];
                let _: () = objc2::msg_send![parent, addSublayer: &*text];
            }
            self.marks.push((dot, text));
        }
        for (i, (dot, text)) in self.marks.iter().enumerate() {
            let Some(m) = marks.get(i) else {
                unsafe {
                    let _: () = objc2::msg_send![&**dot, setHidden: true];
                    let _: () = objc2::msg_send![&**text, setHidden: true];
                }
                continue;
            };
            let ink = colour(m.color, 1.);
            unsafe {
                let _: () = objc2::msg_send![&**dot, setBackgroundColor: &*ink];
                let _: () = objc2::msg_send![&**dot, setFrame: NSRect::new(
                    NSPoint::new(m.x - 3., height - m.y - 3.), NSSize::new(6., 6.))];
                let _: () = objc2::msg_send![&**dot, setHidden: false];
                match m.label {
                    Some(baseline) => {
                        // The line box's top sits an ascent above the baseline.
                        let top = baseline - size;
                        let string = objc2_foundation::NSString::from_str(&m.text);
                        let _: () = objc2::msg_send![&**text, setString: &*string];
                        let _: () = objc2::msg_send![&**text, setForegroundColor: &*ink];
                        let _: () = objc2::msg_send![&**text, setContentsScale: scale];
                        let _: () = objc2::msg_send![&**text, setFrame: NSRect::new(
                            NSPoint::new(m.x + 7., height - top - tall), NSSize::new(120., tall))];
                        let _: () = objc2::msg_send![&**text, setHidden: false];
                    }
                    None => {
                        let _: () = objc2::msg_send![&**text, setHidden: true];
                    }
                }
            }
        }
        self.shown = marks.to_vec();
    }
    fn clear_marks(&mut self) {
        if self.shown.is_empty() {
            return;
        }
        for (dot, text) in &self.marks {
            unsafe {
                let _: () = objc2::msg_send![&**dot, setHidden: true];
                let _: () = objc2::msg_send![&**text, setHidden: true];
            }
        }
        self.shown.clear();
    }
    /// Hide the line and readouts outside the tracks.
    pub fn hide(&mut self) {
        unsafe {
            let _: () = objc2::msg_send![&*self.line, setHidden: true];
        }
        self.clear_marks();
    }
}
impl Drop for Playhead {
    fn drop(&mut self) {
        self.tracks.removeFromSuperlayer();
        self.easing.removeFromSuperlayer();
        self.head.removeFromSuperlayer();
        for (dot, text) in &self.marks {
            unsafe {
                let _: () = objc2::msg_send![&**dot, removeFromSuperlayer];
                let _: () = objc2::msg_send![&**text, removeFromSuperlayer];
            }
        }
    }
}
/// The timeline's skimmer drawn outside GPUI, as the playhead is: a hairline
/// of text ink down the ruler and tracks and its timecode in a chip on the
/// ruler. A scroll under a resting pointer moves the time under it with no
/// panel draw; the playback loop places it from the timeline's facts.
pub struct Skimmer {
    line: Retained<AnyObject>,
    chip: Retained<AnyObject>,
    text: Retained<AnyObject>,
    /// The timecode shown and its width (measured once per text).
    code: Option<(String, f64)>,
}
impl Skimmer {
    pub fn new(parent: &AnyObject, t: &pm_design::Tokens) -> Self {
        let layer = |class: &objc2::runtime::AnyClass| -> Retained<AnyObject> {
            unsafe { Retained::from_raw(objc2::msg_send![class, new]) }.unwrap()
        };
        let (line, chip, text) = (
            layer(objc2::class!(CALayer)),
            layer(objc2::class!(CALayer)),
            layer(objc2::class!(CATextLayer)),
        );
        let font = objc2_app_kit::NSFont::monospacedDigitSystemFontOfSize_weight(
            t.typography.minimum as f64,
            unsafe { objc2_app_kit::NSFontWeightRegular },
        );
        // CATextLayer.font is a CFTypeRef; NSFont is toll-free bridged to CTFont.
        let font_ref = Retained::as_ptr(&font) as *const std::ffi::c_void;
        unsafe {
            let _: () = objc2::msg_send![&*text, setFont: font_ref];
            let _: () = objc2::msg_send![&*text, setFontSize: t.typography.minimum as f64];
            let _: () = objc2::msg_send![&*text, setAlignmentMode: objc2_quartz_core::kCAAlignmentLeft];
            let _: () = objc2::msg_send![&*chip, addSublayer: &*text];
            let _: () = objc2::msg_send![parent, addSublayer: &*line];
            let _: () = objc2::msg_send![parent, addSublayer: &*chip];
            let _: () = objc2::msg_send![&*line, setHidden: true];
            let _: () = objc2::msg_send![&*chip, setHidden: true];
        }
        Self {
            line,
            chip,
            text,
            code: None,
        }
    }
    /// Places it at `x` (window points) over a timeline body from `top` to
    /// `bottom` (window points, y down) in a parent `height` tall (y up):
    /// the line the body's height, the chip on the ruler right of it.
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        &mut self,
        x: f64,
        top: f64,
        bottom: f64,
        code: &str,
        height: f64,
        scale: f64,
        t: &pm_design::Tokens,
    ) {
        let m = t.metrics;
        let (border, size) = (m.border as f64, t.typography.minimum as f64);
        if self.code.as_ref().is_none_or(|(shown, _)| shown != code) {
            let string = objc2_foundation::NSString::from_str(code);
            unsafe {
                let _: () = objc2::msg_send![&*self.text, setString: &*string];
            }
            let fits: NSSize = unsafe { objc2::msg_send![&*self.text, preferredFrameSize] };
            self.code = Some((code.to_owned(), fits.width.ceil()));
        }
        let width = self.code.as_ref().map_or(0., |(_, w)| *w);
        // As the panel's chip was: the text's line (GPUI's default leading),
        // half a gap each side, a hairline border.
        let line_tall = (size * 1.618).round();
        let chip = NSSize::new(width + m.gap as f64 + 2. * border, line_tall + 2. * border);
        let text_tall = (size * 1.2).ceil();
        let ink = colour(t.colors.text, 0x99 as f64 / 255.);
        unsafe {
            let _: () = objc2::msg_send![&*self.line, setBackgroundColor: &*ink];
            let _: () = objc2::msg_send![&*self.line, setFrame: NSRect::new(
                NSPoint::new(x - border / 2., height - bottom), NSSize::new(border, (bottom - top).max(0.)))];
            let _: () = objc2::msg_send![&*self.chip, setBackgroundColor: &*colour(t.colors.floating, 1.)];
            let _: () = objc2::msg_send![&*self.chip, setBorderColor: &*colour(t.colors.separator, 1.)];
            let _: () = objc2::msg_send![&*self.chip, setBorderWidth: border];
            let _: () = objc2::msg_send![&*self.chip, setCornerRadius: m.control_radius as f64];
            let _: () = objc2::msg_send![&*self.chip, setFrame: NSRect::new(
                NSPoint::new(x + 2. * border, height - (top + border) - chip.height), chip)];
            let _: () = objc2::msg_send![&*self.text, setForegroundColor: &*colour(t.colors.text, 1.)];
            let _: () = objc2::msg_send![&*self.text, setContentsScale: scale];
            let _: () = objc2::msg_send![&*self.text, setFrame: NSRect::new(
                NSPoint::new(border + m.gap as f64 / 2., border + (line_tall - text_tall) / 2.),
                NSSize::new(width, text_tall))];
            let _: () = objc2::msg_send![&*self.line, setHidden: false];
            let _: () = objc2::msg_send![&*self.chip, setHidden: false];
        }
    }
    pub fn hide(&mut self) {
        unsafe {
            let _: () = objc2::msg_send![&*self.line, setHidden: true];
            let _: () = objc2::msg_send![&*self.chip, setHidden: true];
        }
    }
}
impl Drop for Skimmer {
    fn drop(&mut self) {
        unsafe {
            let _: () = objc2::msg_send![&*self.line, removeFromSuperlayer];
            let _: () = objc2::msg_send![&*self.chip, removeFromSuperlayer];
        }
    }
}

/// CoreAnimation overlay for the timeline header's stereo master level meter,
/// updated inside `playback.rs`'s `CATransaction` so playback never forces
/// 30 Hz full-window GPUI repaints just to animate two 72×3 pt bars.
pub struct AudioMeter {
    root: Retained<AnyObject>,
    /// Per-channel sublayers: [green, yellow, red, hold, clip_latch].
    channels: [[Retained<AnyObject>; 5]; 2],
    meters: [pm_services::surface_backing::mixer::Meter; 2],
    sampled: Option<Instant>,
    reset_gen: u64,
    visible: bool,
}
impl AudioMeter {
    pub fn new(parent: &AnyObject) -> Self {
        let make = |rgb: u32| -> Retained<AnyObject> {
            let layer: Retained<AnyObject> =
                unsafe { Retained::from_raw(objc2::msg_send![objc2::class!(CALayer), new]) }
                    .unwrap();
            let c = colour(rgb, 1.);
            unsafe {
                let _: () = objc2::msg_send![&*layer, setBackgroundColor: &*c];
            }
            layer
        };
        let root: Retained<AnyObject> =
            unsafe { Retained::from_raw(objc2::msg_send![objc2::class!(CALayer), new]) }.unwrap();
        unsafe {
            let _: () = objc2::msg_send![&*root, setHidden: true];
            let _: () = objc2::msg_send![parent, addSublayer: &*root];
        }
        let channels = std::array::from_fn(|_| {
            let green = make(0x51b477);
            let yellow = make(0xe2bb52);
            let red = make(0xdf625c);
            let hold = make(0xffffff);
            let latch = make(0x454545);
            unsafe {
                for sub in [&green, &yellow, &red, &hold, &latch] {
                    let _: () = objc2::msg_send![&*root, addSublayer: &**sub];
                }
            }
            [green, yellow, red, hold, latch]
        });
        Self {
            root,
            channels,
            meters: Default::default(),
            sampled: None,
            reset_gen: 0,
            visible: false,
        }
    }
    /// Updates the stereo meter inside an active `CATransaction`.
    /// `place` is the `(x, y)` of the meter panel's top-left corner in window
    /// points (y down), matching `audio-meter-panel` (`92×14 pt`).
    pub fn update(
        &mut self,
        place: Option<(f64, f64)>,
        height: f64,
        peaks: Option<[f64; 2]>,
        playing: bool,
        reset_gen: u64,
    ) {
        if self.reset_gen != reset_gen {
            self.reset_gen = reset_gen;
            for m in &mut self.meters {
                m.clear_clip();
            }
        }
        let Some((panel_x, panel_y)) = place else {
            self.hide();
            return;
        };
        let now = Instant::now();
        let dt = self
            .sampled
            .replace(now)
            .map_or(0., |at| now.duration_since(at).as_secs_f64().min(0.25));
        let active_peaks = peaks.filter(|p| playing || p[0].abs() > 0. || p[1].abs() > 0.);
        for (i, meter) in self.meters.iter_mut().enumerate() {
            if let Some(p) = active_peaks {
                let _ = meter.step(p[i], 0., dt);
            } else {
                meter.peak_db = -120.;
                let _ = meter.step(0., 0., dt);
            }
        }
        let lit = playing
            || self
                .meters
                .iter()
                .any(|m| m.peak_db > -60. || m.hold_db > -60. || m.clipped);
        if !lit {
            self.hide();
            return;
        }
        // `audio-meter-panel` sits at `(x - 4, top - 3, 92, 14)` in y-down space;
        // inside our y-up `root` (`92×14`), channel 0 is at `y_up = 14 - (3 + 3) = 8`,
        // channel 1 is at `y_up = 14 - (8 + 3) = 3`.
        let root_y = height - (panel_y + 14.);
        let clip_on = colour(0xdf625c, 1.);
        let clip_off = colour(0x454545, 1.);
        unsafe {
            let _: () = objc2::msg_send![&*self.root, setFrame: NSRect::new(
                NSPoint::new(panel_x, root_y), NSSize::new(92., 14.))];
            for (i, (meter, layers)) in self.meters.iter().zip(&self.channels).enumerate() {
                let y = if i == 0 { 8. } else { 3. };
                for (seg_idx, (lo, hi)) in [(-60., -12.), (-12., -3.), (-3., 0.)]
                    .into_iter()
                    .enumerate()
                {
                    let end = meter.peak_db.clamp(lo, hi);
                    let w = (end - lo) * 1.2;
                    let _: () = objc2::msg_send![&*layers[seg_idx], setFrame: NSRect::new(
                        NSPoint::new(4. + (lo + 60.) * 1.2, y), NSSize::new(w, 3.))];
                    let _: () = objc2::msg_send![&*layers[seg_idx], setHidden: w <= 0.];
                }
                let hold_x = 4. + (meter.hold_db.clamp(-60., 0.) + 60.) * 1.2;
                let _: () = objc2::msg_send![&*layers[3], setFrame: NSRect::new(
                    NSPoint::new(hold_x, y), NSSize::new(1., 3.))];
                let _: () = objc2::msg_send![&*layers[3], setHidden: meter.hold_db <= -60.];
                let _: () = objc2::msg_send![&*layers[4], setFrame: NSRect::new(
                    NSPoint::new(80., y), NSSize::new(5., 3.))];
                let _: () = objc2::msg_send![&*layers[4], setBackgroundColor: if meter.clipped { &*clip_on } else { &*clip_off }];
            }
            if !self.visible {
                self.visible = true;
                let _: () = objc2::msg_send![&*self.root, setHidden: false];
            }
        }
    }
    pub fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            unsafe {
                let _: () = objc2::msg_send![&*self.root, setHidden: true];
            }
        }
    }
}
impl Drop for AudioMeter {
    fn drop(&mut self) {
        unsafe {
            let _: () = objc2::msg_send![&*self.root, removeFromSuperlayer];
        }
    }
}
/// v1's playhead pin, `d` pt square in a y-up layer: a flat top, straight
/// sides down to its shoulders, then a point at the bottom centre.
/// The playing head's frames from the paused geometry: the line in the
/// parent (y up, its foot at `bottom`) and the pin in the line's own
/// coordinates, as `(x, y, w, h)`.
pub(crate) fn flipped(p: &pm_design::Playhead, x: f64, bottom: f64, ruler: f64, tall: f64) -> ([f64; 4], [f64; 4]) {
    let ([px, py, pw, ph], [lx, ly, lw, lh]) = p.geometry(x, ruler, tall);
    let line = [lx, bottom + (tall - (ly + lh)), lw, lh];
    let pin = [px - lx, (ly + lh) - (py + ph), pw, ph];
    (line, pin)
}
fn pin_path(d: f64) -> impl std::ops::Deref<Target = CGMutablePath> {
    let path = CGMutablePath::new();
    let shoulder = d * (5. / 11.);
    unsafe {
        CGMutablePath::move_to_point(Some(&*path), std::ptr::null(), 0., d);
        CGMutablePath::add_line_to_point(Some(&*path), std::ptr::null(), d, d);
        CGMutablePath::add_line_to_point(Some(&*path), std::ptr::null(), d, shoulder);
        CGMutablePath::add_line_to_point(Some(&*path), std::ptr::null(), d / 2., 0.);
        CGMutablePath::add_line_to_point(Some(&*path), std::ptr::null(), 0., shoulder);
    }
    CGMutablePath::close_subpath(Some(&*path));
    path
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn easing_needle_uses_window_coordinates_and_clears_with_the_popup() {
        use gpui::{point, px, size};
        let parent = CALayer::new();
        let window = NSRect::new(NSPoint::new(0., 0.), NSSize::new(800., 600.));
        parent.setFrame(window);
        let mut head = Playhead::new(&parent, CALayer::new().into_super().into_super());
        let popup = Rect::new(point(px(100.), px(200.)), size(px(300.), px(150.)));
        let overlay = |line| Some(EasingOverlay { popup, button: None, line });
        for x in [200., 260.] {
            let line = Rect::new(point(px(x), px(210.)), size(px(1.5), px(130.)));
            head.place_easing(overlay(Some(line)), window);
            assert_eq!(head.easing.frame().origin, NSPoint::new(x as f64, 260.));
            assert!(!head.easing.isHidden());
            assert!(head.tracks.mask().is_some());
        }
        head.place_easing(overlay(None), window);
        assert!(head.easing.isHidden());
        assert!(head.tracks.mask().is_some());
        head.place_easing(None, window);
        assert!(head.tracks.mask().is_none());
    }

    /// Paused/playing parity (looks slice 5): the playing head's CALayer
    /// frames, flipped back to the timeline's top-down space, are exactly
    /// the paused head's pin and line, stock and under a look's playhead.
    #[test]
    fn what_is_drawn_above_gpui_leaves_an_open_picker_clear() {
        let parent = CALayer::new();
        let mut over = Overlay::new(&parent);
        let window = NSRect::new(NSPoint::new(0., 0.), NSSize::new(800., 600.));
        let picker = gpui::Bounds::new(
            gpui::point(gpui::px(100.), gpui::px(200.)),
            gpui::size(gpui::px(300.), gpui::px(100.)),
        );
        over.uncover(&[(picker, 12.)], window);
        assert!(over.layer.mask().is_some());
        assert_eq!(over.layer.frame(), window);
        over.uncover(&[], window);
        assert!(over.layer.mask().is_none());
    }

    #[test]
    fn the_playing_head_places_the_paused_geometry() {
        let stock = pm_design::Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
        let recipes = pm_design::look::Recipes::parse(
            &serde_json::json!({"materials":{"playhead":{"width":3,"head":17}}}),
        )
        .unwrap();
        let looked = stock.clone().with_recipes(std::sync::Arc::new(recipes));
        for t in [stock, looked] {
            let p = t.playhead();
            let (x, bottom, ruler, tall) = (240.5, 30., t.metrics.ruler as f64, 180.);
            let (line, pin) = flipped(&p, x, bottom, ruler, tall);
            let (paused_pin, paused_line) = p.geometry(x, ruler, tall);
            // y up from `bottom` back to y down from the top of `tall`.
            let line_top = tall - (line[1] - bottom) - line[3];
            assert_eq!([line[0], line_top, line[2], line[3]], paused_line);
            let pin_top = line_top + line[3] - pin[1] - pin[3];
            assert_eq!([line[0] + pin[0], pin_top, pin[2], pin[3]], paused_pin);
        }
    }
}
