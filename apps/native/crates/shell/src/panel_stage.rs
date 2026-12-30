//! What a panel drag shows: the panel itself in the hand, and every other
//! panel gliding aside so the place it would take stands open.
//!
//! The panels here are pictures of the window's own, on Core Animation layers
//! in a window over it that no event reaches. The workspace under it is laid
//! out once, on release, so nothing in a panel is drawn while it travels and
//! the motion keeps its pace whatever the app is doing. Every move is a
//! spring added to the ones under way, so a change of mind bends the motion
//! and never restarts it.
use crate::{layout::Rect, window_capture::Picture};
use gpui_macos::composition::NeverWaits;
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::{AnyClass, AnyObject}};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFont, NSScreen, NSView, NSWindow, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGColor, CGEvent, CGImage, CGMutablePath, CGPath};
use objc2_foundation::{NSNumber, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{
    CABasicAnimation, CAFrameRateRange, CALayer, CAMediaTiming, CAShapeLayer, CASpringAnimation, CATextLayer, CATransaction,
    kCACornerCurveContinuous, kCAFillRuleEvenOdd, kCAGravityLeft, kCAGravityResizeAspect,
};
use pm_design::{Tokens, motion::Spring};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Panels making room, and one let go flying home: no overshoot.
const PART: (f64, f64) = (0.26, 0.);
/// The panel coming off the workspace into the hand.
const LIFT: (f64, f64) = (0.24, 0.);
/// The panel landing: it carries the hand's speed, and gives a little.
const LAND: (f64, f64) = (0.3, 0.1);
/// Everything has landed this long after the release.
pub const LANDED: Duration = Duration::from_millis(380);
/// Cross-fades: a panel's new picture, the stage leaving.
pub const FADE: f64 = 0.16;
/// The window reaches this far past the editor's: the panel in the hand is
/// not cut off at its edge.
const MARGIN: f32 = 400.;
/// The most room a panel in the hand takes, how far it may shrink, and how
/// wide for its height and high for its width it may be there: past that it
/// draws in, so what it says stays readable.
const HELD: (f32, f32) = (280., 220.);
const HELD_SCALE: (f32, f32) = (0.3, 0.92);
const HELD_SHAPE: (f32, f32) = (1.9, 1.25);
/// A panel no wider than this keeps its width in the hand.
const HELD_WIDTH: f32 = 360.;

/// How a panel stands while the drag shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Plain,
    /// Not a picture: the live panel shows through (its tabs make room).
    Live,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// A tab of its stack that stays put.
    pub key: String,
    pub rect: Rect,
    pub look: Look,
}
/// The workspace a drag shows now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub cards: Vec<Card>,
    /// The place the panel in the hand would take.
    pub place: Option<Rect>,
    /// The panel it opens in, by one of its tabs.
    pub over: Option<String>,
    /// It has taken it, and is on its way there.
    pub taken: bool,
}

/// The size a panel of `w` by `h` takes in the hand, and the scale it shows
/// at there.
fn in_hand(w: f32, h: f32) -> ((f32, f32), f32) {
    let w = w.min((h * HELD_SHAPE.0).max(HELD_WIDTH));
    let h = h.min(w * HELD_SHAPE.1);
    let scale = (HELD.0 / w.max(1.)).min(HELD.1 / h.max(1.));
    ((w, h), scale.clamp(HELD_SCALE.0, HELD_SCALE.1))
}

/// Colours and shape the pictures are finished with.
struct Paint {
    ground: CFRetained<CGColor>,
    panel: CFRetained<CGColor>,
    viewer: CFRetained<CGColor>,
    edge: CFRetained<CGColor>,
    /// The edge of the panel in the hand, over whatever it passes.
    lifted: CFRetained<CGColor>,
    place: CFRetained<CGColor>,
    shade: CFRetained<CGColor>,
    radius: f64,
    header: f64,
    still: bool,
}
fn colour(rgb: u32, alpha: f32) -> CFRetained<CGColor> {
    let channel = |shift: u32| f64::from((rgb >> shift) & 255) / 255.;
    CGColor::new_srgb(channel(16), channel(8), channel(0), f64::from(alpha))
}
impl Paint {
    fn new(t: &Tokens) -> Self {
        let c = &t.colors;
        Self {
            ground: colour(t.ground().0, 1.),
            panel: colour(c.panel, 1.),
            viewer: colour(t.viewer_surround(), 1.),
            edge: if t.accessibility.increase_contrast {
                colour(c.separator, 1.)
            } else {
                colour(c.text, t.translucency.edge)
            },
            lifted: colour(c.text, t.translucency.edge * 2.),
            place: colour(c.text, t.translucency.hover),
            shade: colour(0, 1.),
            radius: f64::from(t.metrics.panel_radius),
            header: f64::from(t.metrics.header),
            still: t.accessibility.reduce_motion,
        }
    }
}

/// Changes made inside show together, without Core Animation's own fades.
fn at_once<T>(change: impl FnOnce() -> T) -> T {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let out = change();
    CATransaction::commit();
    out
}
/// Adds a spring that makes up `delta`, the way the layer's `path` was just
/// moved, starting at `speed` points a second.
fn spring(layer: &CALayer, path: &str, delta: f64, speed: f64, (duration, bounce): (f64, f64)) {
    if delta.abs() < 1e-4 {
        return;
    }
    let s = Spring::perceptual(duration, bounce);
    let a = CASpringAnimation::animationWithKeyPath(Some(&NSString::from_str(path)));
    a.setMass(1.);
    a.setStiffness(f64::from(s.stiffness));
    a.setDamping(f64::from(s.damping));
    a.setInitialVelocity(-speed / delta);
    a.setAdditive(true);
    // SAFETY: numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f64(delta)));
        a.setToValue(Some(&NSNumber::new_f64(0.)));
    }
    a.setDuration(a.settlingDuration());
    a.setPreferredFrameRateRange(CAFrameRateRange::new(80., 120., 120.));
    layer.addAnimation_forKey(&a, None);
}
fn fade(layer: &CALayer, to: f32, seconds: f64) {
    // SAFETY: a copy of the layer's state, read at once.
    let from = unsafe { layer.presentationLayer() }.map_or(layer.opacity(), |l| l.opacity());
    if layer.opacity() == to && from == to {
        return;
    }
    let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    // SAFETY: numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f32(from)));
        a.setToValue(Some(&NSNumber::new_f32(to)));
    }
    a.setDuration(seconds);
    layer.setOpacity(to);
    layer.addAnimation_forKey(&a, Some(&NSString::from_str("fade")));
}
fn cg(r: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(r.x.into(), r.y.into()),
        NSSize::new(r.w.into(), r.h.into()),
    )
}
/// `picture`'s part at `r`, in points from its top left.
fn crop(picture: &Picture, r: NSRect, scale: f64) -> Option<CFRetained<CGImage>> {
    let px = |v: f64| (v * scale).round();
    CGImage::with_image_in_rect(
        Some(&picture.0),
        NSRect::new(
            NSPoint::new(px(r.origin.x), px(r.origin.y)),
            NSSize::new(px(r.size.width), px(r.size.height)),
        ),
    )
}
/// Takes `layer` away once what comes up over it in `seconds` covers it: both
/// are opaque, so the one dissolves into the other and never into what is
/// under them.
fn fade_after(layer: &CALayer, seconds: f64) {
    // SAFETY: a copy of the layer's state, read at once.
    let from = unsafe { layer.presentationLayer() }.map_or(layer.opacity(), |l| l.opacity());
    let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    // SAFETY: numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f32(from)));
        a.setToValue(Some(&NSNumber::new_f32(1.)));
    }
    a.setDuration(seconds);
    layer.setOpacity(0.);
    layer.addAnimation_forKey(&a, Some(&NSString::from_str("fade")));
}
/// Shows `image` on `layer`, over what it showed in `seconds`.
fn contents(layer: &CALayer, image: &CGImage, seconds: f64) {
    // SAFETY: a CGImage is what a layer's contents take.
    unsafe {
        let image = &*(image as *const CGImage).cast::<AnyObject>();
        if let Some(before) = layer.contents().filter(|_| seconds > 0.) {
            let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("contents")));
            a.setFromValue(Some(&before));
            a.setToValue(Some(image));
            a.setDuration(seconds);
            layer.addAnimation_forKey(&a, Some(&NSString::from_str("contents")));
        }
        layer.setContents(Some(image));
    }
}

/// A panel's picture, laid out for its panel's size.
struct Face {
    layer: Retained<CALayer>,
    size: NSSize,
    /// The viewer's header and its body, fitted to what its panel leaves it.
    viewer: Option<[Retained<CALayer>; 2]>,
    /// Part of it is gone (a tab was torn out): the next picture is a face
    /// of its own.
    spent: bool,
}
/// One panel: its surface and edge, clipped to its rounded shape.
struct Sheet {
    layer: Retained<CALayer>,
    /// The size its panel has in the workspace the drag began in.
    home: (f32, f32),
    face: Option<Face>,
    /// The faces before, under the one coming up.
    before: Vec<Face>,
    rect: Rect,
    viewer: bool,
}
impl Sheet {
    fn new(rect: Rect, viewer: bool, paint: &Paint, scale: f64) -> Self {
        let layer = CALayer::new();
        layer.setContentsScale(scale);
        layer.setBackgroundColor(Some(if viewer { &paint.viewer } else { &paint.panel }));
        layer.setCornerRadius(paint.radius);
        // SAFETY: a constant of the framework.
        layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        layer.setMasksToBounds(true);
        layer.setBorderWidth(0.5);
        layer.setBorderColor(Some(&paint.edge));
        layer.setBounds(NSRect::new(NSPoint::ZERO, cg(rect).size));
        layer.setPosition(middle(rect));
        Self {
            layer,
            home: (rect.w, rect.h),
            face: None,
            before: vec![],
            rect,
            viewer,
        }
    }
    /// Shows `picture`'s part at `from`, where the panel stood in it.
    fn picture(&mut self, picture: &Picture, from: Rect, paint: &Paint, scale: f64, seconds: f64) {
        // Short of the edge the panel drew: this one draws its own, at the
        // size it has now.
        let inset = 1.;
        let whole = cg(from);
        let size = NSSize::new(whole.size.width - 2. * inset, whole.size.height - 2. * inset);
        if size.width < 1. || size.height < 1. {
            return;
        }
        let part = |y: f64, h: f64| {
            NSRect::new(NSPoint::new(inset, inset + y), NSSize::new(size.width, h))
        };
        let place = |layer: &CALayer, r: NSRect| {
            layer.setAnchorPoint(NSPoint::ZERO);
            layer.setPosition(r.origin);
            layer.setBounds(NSRect::new(NSPoint::ZERO, r.size));
        };
        let cut = |layer: &CALayer, r: NSRect, seconds: f64| {
            let at = NSPoint::new(whole.origin.x + r.origin.x, whole.origin.y + r.origin.y);
            if let Some(image) = crop(picture, NSRect::new(at, r.size), scale) {
                contents(layer, &image, seconds);
            }
        };
        let header = (paint.header - inset).min(size.height);
        let (top, rest) = (part(0., header), part(header, size.height - header));
        // The same panel again: its picture changes where it is, whatever
        // way it is on.
        if let Some(face) = self.face.as_mut().filter(|face| !face.spent) {
            if let Some([head, body]) = &face.viewer {
                place(head, top);
                cut(head, top, seconds);
                cut(body, rest, seconds);
                return;
            }
            if face.size == size {
                cut(&face.layer, part(0., size.height), seconds);
                return;
            }
        }
        let layer = CALayer::new();
        let viewer = (self.viewer && rest.size.height >= 1.).then(|| {
            let (head, body) = (CALayer::new(), CALayer::new());
            place(&head, top);
            cut(&head, top, 0.);
            layer.addSublayer(&head);
            cut(&body, rest, 0.);
            // SAFETY: a constant of the framework.
            body.setContentsGravity(unsafe { kCAGravityResizeAspect });
            place(&body, self.body(paint));
            layer.addSublayer(&body);
            [head, body]
        });
        if viewer.is_none() {
            place(&layer, part(0., size.height));
            cut(&layer, part(0., size.height), 0.);
            // Laid out for another size than the sheet has on its way: no
            // corner of the window behind the panel shows in the middle.
            layer.setMasksToBounds(true);
            layer.setCornerRadius(paint.radius - inset);
            // SAFETY: a constant of the framework.
            layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        }
        self.layer.addSublayer(&layer);
        let face = Face { layer, size, viewer, spent: false };
        let Some(before) = self.face.replace(face) else { return };
        fade_after(&before.layer, seconds);
        if let (Some(face), true) = (&self.face, seconds > 0.) {
            face.layer.setOpacity(0.);
            fade(&face.layer, 1., seconds);
        }
        self.before.push(before);
        // One under the last may still be all there is to see of it.
        if self.before.len() > 2 {
            self.before.remove(0).layer.removeFromSuperlayer();
        }
    }
    /// A tab was torn out of the panel: what it showed is gone, and the tabs
    /// that stay close up.
    fn close_up(&mut self, tear: &Tear, picture: &Picture, paint: &Paint, scale: f64) {
        let Some(face) = &self.face else { return };
        let at = face.layer.position();
        let part = |r: NSRect| NSRect::new(NSPoint::new(r.origin.x - at.x, r.origin.y - at.y), r.size);
        let (body, strip) = (CALayer::new(), CALayer::new());
        body.setBackgroundColor(Some(if self.viewer { &paint.viewer } else { &paint.panel }));
        body.setFrame(part(self.body(paint)));
        strip.setBackgroundColor(Some(&colour(tear.ground, 1.)));
        strip.setMasksToBounds(true);
        let (x, y) = (tear.strip.x - self.rect.x, tear.strip.y - self.rect.y);
        strip.setFrame(part(cg(Rect { x, y, ..tear.strip })));
        for tab in &tear.tabs {
            let layer = CALayer::new();
            if let Some(image) = crop(picture, cg(tab.pictured), scale) {
                contents(&layer, &image, 0.);
            }
            // SAFETY: a constant of the framework.
            layer.setContentsGravity(unsafe { kCAGravityLeft });
            layer.setContentsScale(scale);
            layer.setMasksToBounds(true);
            let x = |x: f32| f64::from(x - tear.strip.x);
            layer.setAnchorPoint(NSPoint::ZERO);
            layer.setBounds(cg(Rect { x: 0., y: 0., w: tab.pictured.w, h: tab.pictured.h }));
            layer.setPosition(NSPoint::new(x(tab.to), 0.));
            if !paint.still {
                spring(&layer, "position.x", x(tab.from) - x(tab.to), 0., PART);
            }
            strip.addSublayer(&layer);
        }
        // It goes with the face it is on.
        if let Some(face) = &mut self.face {
            face.spent = true;
            face.layer.addSublayer(&body);
            face.layer.addSublayer(&strip);
        }
    }
    fn body(&self, paint: &Paint) -> NSRect {
        let (w, h) = (f64::from(self.rect.w), f64::from(self.rect.h));
        NSRect::new(
            NSPoint::new(1., paint.header),
            NSSize::new((w - 2.).max(0.), (h - paint.header - 1.).max(0.)),
        )
    }
    /// Sizes the sheet and what it holds.
    fn size(&mut self, w: f32, h: f32, paint: &Paint, motion: Option<(f64, f64)>) {
        let by = (f64::from(self.rect.w - w), f64::from(self.rect.h - h));
        self.rect.w = w;
        self.rect.h = h;
        self.layer
            .setBounds(NSRect::new(NSPoint::ZERO, cg(self.rect).size));
        let body = self.face.as_ref().and_then(|f| f.viewer.as_ref()).map(|[_, body]| body.clone());
        if let Some(body) = &body {
            body.setBounds(NSRect::new(NSPoint::ZERO, self.body(paint).size));
        }
        if let Some(motion) = motion {
            for layer in [Some(&self.layer), body.as_ref()].into_iter().flatten() {
                spring(layer, "bounds.size.width", by.0, 0., motion);
                spring(layer, "bounds.size.height", by.1, 0., motion);
            }
        }
    }
    /// Takes the panel to `to`.
    fn travel(&mut self, to: Rect, paint: &Paint, motion: Option<(f64, f64)>) {
        if self.rect == to {
            return;
        }
        let (from, at) = (middle(self.rect), middle(to));
        self.size(to.w, to.h, paint, motion);
        self.rect = to;
        self.layer.setPosition(at);
        if let Some(motion) = motion {
            spring(&self.layer, "position.x", from.x - at.x, 0., motion);
            spring(&self.layer, "position.y", from.y - at.y, 0., motion);
        }
    }
}
fn middle(r: Rect) -> NSPoint {
    NSPoint::new(f64::from(r.x + r.w / 2.), f64::from(r.y + r.h / 2.))
}

/// The panel in the hand: a shadow with its sheet, held where it was pressed.
struct Held {
    layer: Retained<CALayer>,
    sheet: Sheet,
    /// The pressed place, as a share of the panel's size.
    grab: (f64, f64),
    scale: f64,
    shown: bool,
    follower: Option<Follower>,
    /// Its own tab where its stack's tabs were: they stay behind.
    label: Option<Retained<CALayer>>,
}

impl Held {
    /// Shows the panel as it stands at `from` in `picture`.
    fn arrive(&mut self, picture: &Picture, from: Rect, paint: &Paint, scale: f64, seconds: f64) {
        self.sheet.picture(picture, from, paint, scale, seconds);
        if let Some(label) = &self.label {
            fade(label, 0., seconds);
        }
    }
    fn size(&mut self, w: f32, h: f32, paint: &Paint, motion: Option<(f64, f64)>) {
        let was = self.sheet.rect;
        self.sheet.size(w, h, paint, motion);
        let size = cg(self.sheet.rect).size;
        self.layer.setBounds(NSRect::new(NSPoint::ZERO, size));
        if let Some(motion) = motion {
            spring(&self.layer, "bounds.size.width", (was.w - w).into(), 0., motion);
            spring(&self.layer, "bounds.size.height", (was.h - h).into(), 0., motion);
        }
    }
}

/// The stage over one editor window, while a panel is dragged and lands.
pub struct Stage {
    window: Retained<NSWindow>,
    root: Retained<CALayer>,
    ground: Retained<CAShapeLayer>,
    place: Retained<CALayer>,
    cards: HashMap<String, Sheet>,
    looks: HashMap<String, Look>,
    held: Option<Held>,
    area: Rect,
    /// The editor's top left corner on the screen, counting down.
    origin: NSPoint,
    paint: Paint,
    scale: f64,
    /// The drag it shows.
    pub serial: u64,
    pub landing: Option<Landing>,
    /// What it shows.
    pub scene: Scene,
    /// New pictures are on their way.
    pub refreshing: bool,
    /// How often the workspace under it was laid out anew, and whether the
    /// window has drawn the last.
    pub laid: u64,
    pub ready: bool,
    /// The stack a tab was torn from has its picture without it.
    pub based: bool,
    /// The workspace as a release would leave it: its picture, and where its
    /// panels and the one in the hand stand there.
    arrival: Option<(Rc<Picture>, Vec<(String, Rect)>, Option<Rect>)>,
    /// The window under it is drawn all along and must not wait.
    _under: Option<NeverWaits>,
}
/// The editor's window as GPUI draws it: its view on a Metal layer.
fn drawn_view(window: &NSWindow) -> Option<Retained<NSView>> {
    let metal = AnyClass::get(c"CAMetalLayer")?;
    let content = window.contentView()?;
    std::iter::once(content.clone())
        .chain(content.subviews())
        .find(|view| view.layer().is_some_and(|layer| layer.isKindOfClass(metal)))
}
/// A panel as it stands when it is picked up.
pub struct Home {
    pub key: String,
    pub rect: Rect,
    pub viewer: bool,
    /// The strip it is torn from, and its title as its own tab.
    pub tab: Option<Tab>,
    /// The tabs a torn one leaves.
    pub tear: Option<Tear>,
}
/// A strip a tab was torn from, and the tabs that stay in it.
pub struct Tear {
    pub strip: Rect,
    pub ground: u32,
    pub tabs: Vec<Staying>,
}
/// A tab that stays: where the picture shows it, and its left edge now and
/// once the strip has closed up.
pub struct Staying {
    pub pictured: Rect,
    pub from: f32,
    pub to: f32,
}
pub struct Tab {
    pub strip: Rect,
    pub title: String,
    pub width: f32,
    pub size: f32,
    pub radius: f32,
    pub ground: u32,
    pub ink: u32,
}
impl Tab {
    /// The strip with this tab alone in it.
    fn layer(&self, paint: &Paint, scale: f64) -> Retained<CALayer> {
        let (strip, pill, text) = (CALayer::new(), CALayer::new(), CATextLayer::new());
        strip.setBackgroundColor(Some(&paint.panel));
        pill.setBackgroundColor(Some(&colour(self.ground, 1.)));
        pill.setCornerRadius(self.radius.into());
        // SAFETY: a constant of the framework.
        pill.setCornerCurve(unsafe { kCACornerCurveContinuous });
        let (w, h) = (self.width, self.strip.h);
        pill.setFrame(cg(Rect { x: 0., y: 0., w, h }));
        let font = NSFont::systemFontOfSize(self.size.into());
        let line = (font.ascender() - font.descender() + font.leading()) as f32;
        let pad = pm_design::tab::PANEL_PAD;
        // SAFETY: an NSFont is what a text layer's font takes, and a string
        // its text.
        unsafe {
            text.setFont(Some(&*Retained::as_ptr(&font).cast()));
            text.setString(Some(&NSString::from_str(&self.title)));
        }
        text.setFontSize(self.size.into());
        text.setForegroundColor(Some(&colour(self.ink, 1.)));
        text.setContentsScale(scale);
        text.setFrame(cg(Rect { x: pad, y: (h - line) / 2., w: w - pad, h: line }));
        pill.addSublayer(&text);
        strip.addSublayer(&pill);
        strip
    }
}
/// Keeps the panel in the hand on the pointer, on a thread of its own: it
/// stays there whatever the app is busy with.
struct Follower {
    held: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
/// Oftener than any display shows a frame, so none is a frame behind.
const FOLLOW: Duration = Duration::from_millis(3);
impl Follower {
    /// `origin` is the editor window's top left corner on the screen, in
    /// points down from the first screen's top.
    fn new(layer: &Retained<CALayer>, origin: NSPoint) -> Self {
        struct Shared(Retained<CALayer>);
        // SAFETY: this side only sets the position, in transactions of its
        // own, which layers take from any thread; the main thread sets it
        // only before this starts and after it has ended.
        unsafe impl Send for Shared {}
        let (held, shared) = (Arc::new(AtomicBool::new(true)), Shared(layer.clone()));
        let going = held.clone();
        let thread = std::thread::Builder::new().name("panel-drag".into()).spawn(move || {
            let shared = shared;
            let mut was = None;
            while going.load(Ordering::Acquire) {
                let at = CGEvent::location(CGEvent::new(None).as_deref());
                if was != Some(at) {
                    was = Some(at);
                    objc2::rc::autoreleasepool(|_| {
                        at_once(|| {
                            let (x, y) = (at.x - origin.x, at.y - origin.y);
                            shared.0.setPosition(NSPoint::new(x, y));
                        });
                        CATransaction::flush();
                    });
                }
                std::thread::sleep(FOLLOW);
            }
        });
        Self { held, thread: thread.ok() }
    }
}
impl Drop for Follower {
    fn drop(&mut self) {
        self.held.store(false, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
/// Where a drag left the workspace.
pub struct Landing {
    /// The panel let go, and all that were in the hand.
    pub id: String,
    pub moving: Vec<String>,
    /// It was let go in a strip, as a tab.
    pub strip: bool,
    /// It joined a stack, from its strip or from over it.
    pub joins: bool,
}

impl Stage {
    /// Over `area` of `parent`, every panel where it stands in `picture`.
    /// `held` is the panel in the hand and where it was pressed; None for one
    /// dragged in a window of its own, which stays in front.
    pub fn new(
        parent: &NSWindow,
        picture: Option<&Picture>,
        t: &Tokens,
        area: Rect,
        home: Vec<Home>,
        held: Option<(Home, (f32, f32))>,
    ) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let under = drawn_view(parent).map(|view| NeverWaits::new(&view));
        let frame = parent.frame();
        let top = NSScreen::screens(mtm).firstObject()?.frame().size.height;
        let origin = NSPoint::new(frame.origin.x, top - frame.origin.y - frame.size.height);
        let margin = f64::from(MARGIN);
        let frame = NSRect::new(
            NSPoint::new(frame.origin.x - margin, frame.origin.y - margin),
            NSSize::new(
                frame.size.width + 2. * margin,
                frame.size.height + 2. * margin,
            ),
        );
        // SAFETY: a plain window, kept by this side alone.
        let window: Retained<NSWindow> = unsafe {
            let window: Retained<NSWindow> = msg_send![
                NSWindow::alloc(mtm),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ];
            window.setReleasedWhenClosed(false);
            window
        };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::Transient
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let scale = parent.backingScaleFactor();
        let paint = Paint::new(t);
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, frame.size),
        );
        let floor = CALayer::new();
        view.setLayer(Some(&floor));
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        let stage = at_once(|| {
            let root = CALayer::new();
            root.setAnchorPoint(NSPoint::ZERO);
            root.setPosition(NSPoint::new(margin, margin));
            // Counting down from the top, as the editor does. AppKit keeps the
            // view's own layer its way up.
            let base = CALayer::new();
            base.setGeometryFlipped(true);
            base.setFrame(NSRect::new(NSPoint::ZERO, frame.size));
            floor.addSublayer(&base);
            base.addSublayer(&root);
            let ground = CAShapeLayer::new();
            ground.setFillColor(Some(&paint.ground));
            // SAFETY: a constant of the framework.
            ground.setFillRule(unsafe { kCAFillRuleEvenOdd });
            root.addSublayer(&ground);
            let place = CALayer::new();
            place.setBackgroundColor(Some(&paint.place));
            place.setBorderColor(Some(&paint.lifted));
            place.setBorderWidth(1.);
            place.setCornerRadius(paint.radius);
            place.setCornerCurve(unsafe { kCACornerCurveContinuous });
            place.setOpacity(0.);
            let sheet = |home: &Home| {
                let mut sheet = Sheet::new(home.rect, home.viewer, &paint, scale);
                if let Some(picture) = picture {
                    sheet.picture(picture, home.rect, &paint, scale, 0.);
                    if let Some(tear) = &home.tear {
                        sheet.close_up(tear, picture, &paint, scale);
                    }
                }
                sheet
            };
            let cards: HashMap<_, _> = home
                .iter()
                .map(|home| {
                    let sheet = sheet(home);
                    root.addSublayer(&sheet.layer);
                    (home.key.clone(), sheet)
                })
                .collect();
            // Over the panels: it marks the one it would join.
            root.addSublayer(&place);
            let held = held.map(|(home, press)| {
                let sheet = sheet(&home);
                let r = home.rect;
                let layer = CALayer::new();
                let grab = (
                    f64::from(((press.0 - r.x) / r.w.max(1.)).clamp(0., 1.)),
                    f64::from(((press.1 - r.y) / r.h.max(1.)).clamp(0., 1.)),
                );
                layer.setAnchorPoint(NSPoint::new(grab.0, grab.1));
                layer.setBounds(NSRect::new(NSPoint::ZERO, cg(r).size));
                layer.setPosition(NSPoint::new(press.0.into(), press.1.into()));
                sheet.layer.setAnchorPoint(NSPoint::ZERO);
                sheet.layer.setPosition(NSPoint::ZERO);
                layer.addSublayer(&sheet.layer);
                let label = home.tab.map(|tab| {
                    let label = tab.layer(&paint, scale);
                    let (x, y) = (tab.strip.x - r.x, tab.strip.y - r.y);
                    label.setFrame(cg(Rect { x, y, ..tab.strip }));
                    sheet.layer.addSublayer(&label);
                    label
                });
                root.addSublayer(&layer);
                Held {
                    layer,
                    sheet,
                    grab,
                    scale: 1.,
                    shown: true,
                    follower: None,
                    label,
                }
            });
            let mut stage = Self {
                window,
                root,
                ground,
                place,
                cards,
                looks: HashMap::new(),
                held,
                area,
                origin,
                paint,
                scale,
                serial: 0,
                landing: None,
                scene: Scene::default(),
                refreshing: false,
                laid: 0,
                ready: true,
                based: true,
                arrival: None,
                _under: under,
            };
            stage.open(&[]);
            stage
        });
        // Just above the editor, and under its other windows: a panel dragged
        // in one of its own stays in front. AppKit stands an editor's windows
        // in the order they joined it.
        let others: Vec<_> = parent.childWindows().iter().flat_map(|w| w.to_vec()).collect();
        unsafe {
            parent.addChildWindow_ordered(&stage.window, NSWindowOrderingMode::Above);
        }
        for other in others.iter().filter(|w| w.isVisible()) {
            parent.removeChildWindow(other);
            gpui_macos::child_window::attach(other, parent);
        }
        Some(stage)
    }
    pub fn has(&self, key: &str) -> bool {
        self.cards.contains_key(key)
    }
    fn motion(&self, spring: (f64, f64)) -> Option<(f64, f64)> {
        (!self.paint.still).then_some(spring)
    }
    /// The ground everywhere but over `live` panels.
    fn open(&mut self, live: &[Rect]) {
        let path = CGMutablePath::new();
        for r in [self.area].iter().chain(live) {
            // SAFETY: no transform.
            unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), cg(*r)) };
        }
        self.ground.setPath(Some(&path));
    }
    /// Lifts the panel out of the workspace into the hand, at `at` by now.
    pub fn lift(&mut self, at: (f32, f32)) {
        let motion = self.motion(LIFT);
        let Some(held) = &mut self.held else { return };
        let was = held.sheet.rect;
        let ((w, h), to) = in_hand(was.w, was.h);
        let to = f64::from(to);
        at_once(|| {
            held.size(w, h, &self.paint, motion);
            let layer = &held.layer;
            layer.setAffineTransform(scaled(to));
            if let Some(motion) = motion {
                spring(layer, "transform.scale", held.scale - to, 0., motion);
            }
            held.scale = to;
            layer.setShadowColor(Some(&self.paint.shade));
            layer.setShadowRadius(22. / to);
            layer.setShadowOffset(NSSize::new(0., 10. / to));
            let r = NSRect::new(NSPoint::ZERO, cg(held.sheet.rect).size);
            let round = self.paint.radius.min(r.size.width / 2.).min(r.size.height / 2.);
            // SAFETY: the radii fit the rectangle.
            let path = unsafe { CGPath::with_rounded_rect(r, round, round, std::ptr::null()) };
            layer.setShadowPath(Some(&path));
            // The way made before the drag began is caught up on, not jumped.
            let from = layer.position();
            let to = NSPoint::new(at.0.into(), at.1.into());
            layer.setPosition(to);
            if let Some(motion) = motion {
                spring(layer, "position.x", from.x - to.x, 0., motion);
                spring(layer, "position.y", from.y - to.y, 0., motion);
            }
            layer.setShadowOpacity(0.5);
            held.sheet.layer.setBorderColor(Some(&self.paint.lifted));
            let a =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("shadowOpacity")));
            // SAFETY: a number for a numeric key path.
            unsafe { a.setFromValue(Some(&NSNumber::new_f64(0.))) };
            a.setDuration(0.2);
            layer.addAnimation_forKey(&a, None);
        });
        CATransaction::flush();
        held.follower = Some(Follower::new(&held.layer, self.origin));
    }
    /// Whether the panel in the hand shows, or a strip holds it as a tab.
    pub fn hold(&mut self, shown: bool) {
        if let Some(held) = &mut self.held
            && held.shown != shown
        {
            held.shown = shown;
            at_once(|| fade(&held.layer, if shown { 1. } else { 0. }, 0.12));
        }
    }
    /// Shows `scene`; `glide` false takes it at once (the column scrolls).
    pub fn show(&mut self, scene: Scene, glide: bool) {
        let motion = self.motion(PART).filter(|_| glide);
        let live: Vec<Rect> = scene
            .cards
            .iter()
            .filter(|c| c.look == Look::Live)
            .map(|c| c.rect)
            .collect();
        at_once(|| {
            self.open(&live);
            for (key, sheet) in &self.cards {
                if !scene.cards.iter().any(|c| c.key == *key) {
                    fade(&sheet.layer, 0., FADE);
                }
            }
            for card in &scene.cards {
                // A dock the drop would open brings panels not seen before.
                let sheet = self.cards.entry(card.key.clone()).or_insert_with(|| {
                    let sheet = Sheet::new(card.rect, false, &self.paint, self.scale);
                    sheet.layer.setOpacity(0.);
                    self.root.insertSublayer_below(&sheet.layer, Some(&self.place));
                    sheet
                });
                sheet.travel(card.rect, &self.paint, motion);
                let was = self
                    .looks
                    .insert(card.key.clone(), card.look)
                    .unwrap_or(Look::Plain);
                if was == Look::Live {
                    // Its picture is what already shows through.
                    sheet.layer.removeAnimationForKey(&NSString::from_str("fade"));
                    sheet.layer.setOpacity(1.);
                }
                fade(&sheet.layer, if card.look == Look::Live { 0. } else { 1. }, FADE);
            }
            match scene.place.filter(|r| r.w > 0. && r.h > 0.) {
                Some(r) => self.open_place(r, scene.over == self.scene.over, scene.taken, motion),
                None => fade(&self.place, 0., FADE),
            }
        });
        self.scene = scene;
    }
    /// Shows the place at `r`: it travels within the panel it opened in, and
    /// opens anew in another.
    fn open_place(&mut self, r: Rect, near: bool, taken: bool, motion: Option<(f64, f64)>) {
        let was = self.scene.place;
        let layer = &self.place;
        let fill = if taken { &self.paint.panel } else { &self.paint.place };
        // SAFETY: a copy of the layer's state, read at once.
        let before = unsafe { layer.presentationLayer() }.and_then(|l| l.backgroundColor());
        layer.setBackgroundColor(Some(fill));
        if let Some(before) = before.filter(|_| was.is_some()) {
            let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("backgroundColor")));
            // SAFETY: a CGColor is what the key path takes.
            unsafe { a.setFromValue(Some(&*(&*before as *const CGColor).cast::<AnyObject>())) };
            a.setDuration(0.1);
            layer.addAnimation_forKey(&a, Some(&NSString::from_str("fill")));
        }
        let (from, to) = (was.map(middle), middle(r));
        layer.setBounds(NSRect::new(NSPoint::ZERO, cg(r).size));
        layer.setPosition(to);
        match (was, from, motion) {
            (Some(was), Some(from), Some(motion)) if near => {
                if was != r {
                    spring(layer, "position.x", from.x - to.x, 0., motion);
                    spring(layer, "position.y", from.y - to.y, 0., motion);
                    spring(layer, "bounds.size.width", (was.w - r.w).into(), 0., motion);
                    spring(layer, "bounds.size.height", (was.h - r.h).into(), 0., motion);
                }
            }
            (Some(was), ..) if was == r => {}
            _ => {
                layer.removeAllAnimations();
                let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
                // SAFETY: a number for a numeric key path.
                unsafe { a.setFromValue(Some(&NSNumber::new_f32(0.))) };
                a.setDuration(0.12);
                layer.setOpacity(1.);
                layer.addAnimation_forKey(&a, Some(&NSString::from_str("fade")));
                if let Some(motion) = motion {
                    spring(layer, "transform.scale", -0.03, 0., motion);
                }
                return;
            }
        }
        fade(layer, 1., 0.12);
    }
    /// Lets the panel go at `speed`, to land at `to`.
    pub fn land(&mut self, to: Rect, speed: (f32, f32)) {
        let motion = self.motion(LAND);
        let Some(held) = &mut self.held else { return };
        held.follower = None;
        at_once(|| {
            let from = held.layer.position();
            let rest = held.layer.shadowOpacity() == 0.;
            let at = NSPoint::new(
                f64::from(to.x) + held.grab.0 * f64::from(to.w),
                f64::from(to.y) + held.grab.1 * f64::from(to.h),
            );
            held.size(to.w, to.h, &self.paint, motion);
            let layer = &held.layer;
            layer.setPosition(at);
            layer.setAffineTransform(scaled(1.));
            if let Some(motion) = motion {
                spring(layer, "position.x", from.x - at.x, speed.0.into(), motion);
                spring(layer, "position.y", from.y - at.y, speed.1.into(), motion);
                spring(layer, "transform.scale", held.scale - 1., 0., motion);
            }
            held.scale = 1.;
            held.sheet.layer.setBorderColor(Some(&self.paint.edge));
            if rest {
                return;
            }
            let a =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("shadowOpacity")));
            // SAFETY: a number for a numeric key path.
            unsafe { a.setFromValue(Some(&NSNumber::new_f32(layer.shadowOpacity()))) };
            a.setDuration(0.28);
            layer.setShadowOpacity(0.);
            layer.addAnimation_forKey(&a, None);
        });
    }
    /// The workspace changes under the stage: how a release would leave it
    /// is not known yet.
    pub fn forget_arrival(&mut self) {
        self.arrival = None;
    }
    /// The panel is let go, and the workspace is what was `foreseen` or not:
    /// its panels show what they will on their way there.
    pub fn arrive(&mut self, foreseen: bool) {
        if let Some((picture, cards, held)) = self.arrival.take().filter(|_| foreseen) {
            self.picture(&picture, cards, held, FADE);
        }
    }
    /// New pictures of the panels, each from where it stood in `picture`;
    /// they come up over the old ones in `seconds`. While the panel is in the
    /// hand those laid out for another size wait: theirs is what a release
    /// would make them.
    pub fn picture(
        &mut self,
        picture: &Rc<Picture>,
        cards: Vec<(String, Rect)>,
        held: Option<Rect>,
        seconds: f64,
    ) {
        let landing = self.landing.is_some();
        at_once(|| {
            for (key, from) in &cards {
                if let Some(sheet) = self.cards.get_mut(key) {
                    let (w, h) = sheet.home;
                    if landing || ((w - from.w).abs() < 0.5 && (h - from.h).abs() < 0.5) {
                        sheet.picture(picture, *from, &self.paint, self.scale, seconds);
                    }
                }
            }
            if !landing {
                self.arrival = Some((picture.clone(), cards, held));
            } else if let (Some(held), Some(from)) = (&mut self.held, held) {
                held.arrive(picture, from, &self.paint, self.scale, seconds);
            }
        });
    }
    /// Fades the stage over [`FADE`]; its owner lets it go after.
    pub fn leave(&self) {
        at_once(|| fade(&self.root, 0., FADE));
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(parent) = self.window.parentWindow() {
            parent.removeChildWindow(&self.window);
        }
        self.window.orderOut(None);
    }
}
fn scaled(by: f64) -> objc2_core_foundation::CGAffineTransform {
    objc2_core_foundation::CGAffineTransform {
        a: by,
        b: 0.,
        c: 0.,
        d: by,
        tx: 0.,
        ty: 0.,
    }
}

#[cfg(test)]
mod tests {
    use super::{HELD, HELD_SCALE, in_hand};

    /// Whatever its size, a panel in the hand leaves the workspace in view,
    /// and is never so small that its title cannot be read.
    #[test]
    fn a_panel_in_the_hand_is_small_enough_to_see_past() {
        for (w, h) in [(1400., 380.), (1120., 220.), (300., 900.), (900., 700.), (260., 120.)] {
            let ((w, h), s) = in_hand(w, h);
            assert!(w * s <= HELD.0 + 0.1 && h * s <= HELD.1 + 0.1, "{w}x{h}: {s}");
            assert!(s >= HELD_SCALE.0, "{w}x{h}: {s}");
        }
    }
}
