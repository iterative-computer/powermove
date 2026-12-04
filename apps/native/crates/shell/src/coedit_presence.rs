//! The Agent presence pill, in the toolbar's own grammar: the system's glass
//! pill at the tool group's height, the agent's mark, what the run is doing
//! in one line (whole, never cut to "…": a line longer than its room fades
//! out at its end), and quiet Pause and Stop buttons with the toolbar's bezel
//! only under the pointer. Its width hugs the line up to a cap; a new line
//! cross-fades in. The native view and the layout tests share this layout.
use super::*;
use objc2::AnyThread;
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSInsetRect, NSRunLoop, NSRunLoopCommonModes, NSTimer,
};
use objc2_quartz_core::{CAMediaTiming, CATransition, kCATransitionFade};
use pm_design::motion::{Analytic, Preset};
use std::time::Instant;

/// The toolbar's glass pill (the tools group, Export), measured on macOS 26.
pub(super) const HEIGHT: f64 = 36.;
const MIN_WIDTH: f64 = 72.;
const MAX_WIDTH: f64 = 340.;
/// The mark's lead and size, and the room between it and the line.
const LEADING: f64 = 12.;
const MARK: f64 = 16.;
const MARK_GAP: f64 = 6.;
/// The line's end to the capsule's (the glass bar's lead).
const TRAILING: f64 = 14.;
/// A label in an NSTextField stands 2 pt inside its frame.
const TEXT_INSET: f64 = 2.;
const FONT: f64 = 13.;
const BADGE_GAP: f64 = 6.;
const BADGE_PAD: f64 = 4.;
const BADGE_HEIGHT: f64 = 16.;
const UNDO_GAP: f64 = 10.;
const UNDO_PAD: f64 = 5.;
const UNDO_HEIGHT: f64 = 22.;
/// Pause and Stop: toolbar buttons (bezel under the pointer only), their
/// glyphs smaller than the toolbar's so they stay quiet beside the line.
const ACTION: f64 = 28.;
const ACTION_GLYPH: f64 = 11.;
const ACTIONS_GAP: f64 = 4.;
const ACTIONS_INSET: f64 = 4.;
const ACTIONS_WIDTH: f64 = 2. * ACTION;
const SIZE_SECONDS: f64 = 0.180;
const TEXT_SECONDS: f64 = 0.200;

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn centered(x: f64, w: f64, h: f64) -> NSRect {
    rect(x, ((HEIGHT - h) / 2.).round(), w, h)
}

fn capsule(rect: NSRect, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius)
}

pub(super) fn title(text: &str, size: f64, color: &NSColor) -> Retained<NSAttributedString> {
    let font = NSFont::systemFontOfSize(size);
    let attrs = NSDictionary::from_slices(
        &[unsafe { NSFontAttributeName }, unsafe {
            NSForegroundColorAttributeName
        }],
        &[&*font as &AnyObject, color as &AnyObject],
    );
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    }
}

fn text_width(text: &str) -> f64 {
    title(text, FONT, &NSColor::labelColor()).size().width.ceil()
}

/// A step as the pill says it: whole words on one line, without a trailing
/// "…" (the pill's own motion says it is ongoing); `None` when nothing in it
/// is a word.
pub(super) fn step(text: &str) -> Option<String> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = flat.as_str().trim_end();
    while let Some(rest) = s.strip_suffix('…').or_else(|| s.strip_suffix("...")) {
        s = rest.trim_end();
    }
    s.chars().any(char::is_alphanumeric).then(|| s.to_owned())
}

/// The run's state, or its whole current step while it works; "Thinking"
/// before it has one (`Session::live_step`).
fn copy(status: &AgentStatus) -> String {
    if !status.working {
        status
            .undo_feedback
            .unwrap_or(if status.failed {
                "Needs attention"
            } else if status.stopped {
                "Stopped"
            } else {
                "Done"
            })
            .into()
    } else if status.attention {
        "Needs your answer".into()
    } else if status.paused {
        "Paused · ⇧⌘. to resume".into()
    } else if status.held {
        "Waiting for you to finish".into()
    } else {
        status
            .progress
            .as_deref()
            .and_then(step)
            .unwrap_or_else(|| "Thinking".into())
    }
}

struct Content {
    text: String,
    working: bool,
    badge: Option<Retained<NSAttributedString>>,
    undo: Option<Retained<NSAttributedString>>,
}

impl Content {
    fn new(status: &AgentStatus, t: &Tokens) -> Self {
        let count = status.additional_runs;
        Self {
            working: status.working,
            text: copy(status),
            badge: (status.working && count > 0)
                .then(|| title(&format!("+{count}"), 10., &NSColor::secondaryLabelColor())),
            undo: (!status.working
                && status.undo_available
                && status.undo_feedback != Some(AgentStatus::UNDOING))
                .then(|| title("Undo", 13., &native_color(t.colors.accent_text))),
        }
    }

    fn badge_width(&self) -> f64 {
        self.badge
            .as_ref()
            .map_or(0., |badge| badge.size().width.ceil() + 2. * BADGE_PAD)
    }

    fn undo_width(&self) -> f64 {
        self.undo
            .as_ref()
            .map_or(0., |undo| undo.size().width.ceil() + 2. * UNDO_PAD)
    }

    /// Everything but the line: the mark before it, and after it the badge,
    /// Undo, and Pause and Stop (or the trailing room).
    fn fixed(&self) -> f64 {
        let after = if self.working {
            ACTIONS_GAP + ACTIONS_WIDTH + ACTIONS_INSET
        } else {
            TRAILING
        };
        LEADING
            + MARK
            + MARK_GAP
            + self.badge.as_ref().map_or(0., |_| BADGE_GAP + self.badge_width())
            + self.undo.as_ref().map_or(0., |_| UNDO_GAP + self.undo_width())
            + after
    }

    /// The width that hugs the whole line, within the pill's bounds.
    fn preferred_width(&self) -> f64 {
        (self.fixed() + text_width(&self.text)).clamp(MIN_WIDTH, MAX_WIDTH)
    }

    fn layout(&self, width: f64) -> Layout {
        let text_x = LEADING + MARK + MARK_GAP;
        let natural = text_width(&self.text);
        let room = (width - self.fixed()).max(0.);
        let shown = natural.min(room);
        let end = text_x + shown;
        Layout {
            width,
            text: self.text.clone(),
            text_x,
            natural,
            shown,
            mark: centered(LEADING, MARK, MARK),
            badge: self.badge.as_ref().map(|badge| {
                (
                    centered(end + BADGE_GAP, self.badge_width(), BADGE_HEIGHT),
                    badge.clone(),
                )
            }),
            undo: self.undo.as_ref().map(|undo| {
                (
                    centered(end + UNDO_GAP, self.undo_width(), UNDO_HEIGHT),
                    undo.clone(),
                )
            }),
            actions: self.working.then(|| {
                centered(
                    width - ACTIONS_INSET - ACTIONS_WIDTH,
                    ACTIONS_WIDTH,
                    ACTION,
                )
            }),
        }
    }
}

/// Where everything stands in a pill `width` wide.
pub(super) struct Layout {
    pub(super) width: f64,
    /// The whole line: never shortened, only faded where it is cut.
    pub(super) text: String,
    pub(super) text_x: f64,
    /// The line's own width, and how much of it shows.
    pub(super) natural: f64,
    pub(super) shown: f64,
    pub(super) mark: NSRect,
    pub(super) badge: Option<(NSRect, Retained<NSAttributedString>)>,
    pub(super) undo: Option<(NSRect, Retained<NSAttributedString>)>,
    pub(super) actions: Option<NSRect>,
}

impl Layout {
    /// The line is longer than its room: its end fades out.
    pub(super) fn cut(&self) -> bool {
        self.shown + 0.5 < self.natural
    }
}

#[cfg(test)]
pub(super) fn layout(status: &AgentStatus, t: &Tokens) -> Layout {
    let content = Content::new(status, t);
    content.layout(content.preferred_width())
}

#[cfg(test)]
pub(super) fn layout_at(status: &AgentStatus, t: &Tokens, width: f64) -> Layout {
    Content::new(status, t).layout(width)
}

fn draw_centered(text: &NSAttributedString, r: NSRect) {
    let s = text.size();
    text.drawAtPoint(NSPoint::new(
        r.origin.x + (r.size.width - s.width) / 2.,
        r.origin.y + (r.size.height - s.height) / 2.,
    ));
}

/// What the mark shows: the agent's sparkles while a run is on (in the
/// label's ink and breathing while it works, quieter while it waits, the
/// warning colour while it needs an answer); a check, or a dot for other
/// feedback, once it is done.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mark {
    Working,
    Waiting,
    Attention,
    Done,
    Feedback,
}

impl Mark {
    fn of(status: &AgentStatus) -> Self {
        if status.working {
            if status.attention {
                Mark::Attention
            } else if status.paused || status.held {
                Mark::Waiting
            } else {
                Mark::Working
            }
        } else if status.undo_feedback.is_none_or(|f| f == AgentStatus::UNDONE) {
            Mark::Done
        } else {
            Mark::Feedback
        }
    }

    fn image(self) -> Option<Retained<NSImage>> {
        if matches!(self, Mark::Working | Mark::Waiting | Mark::Attention) {
            let image =
                glyph_image(crate::icons::glyph("sparkles")?, ACTION_GLYPH + 3., "Agent")?;
            image.setTemplate(true);
            return Some(image);
        }
        let feedback = self == Mark::Feedback;
        let draw = block2::RcBlock::new(move |_: NSRect| -> objc2::runtime::Bool {
            NSColor::blackColor().set();
            if feedback {
                NSBezierPath::bezierPathWithOvalInRect(rect(5., 5., 6., 6.)).fill();
            } else {
                let check = NSBezierPath::bezierPath();
                check.setLineWidth(1.5);
                check.setLineCapStyle(NSLineCapStyle::Round);
                check.setLineJoinStyle(NSLineJoinStyle::Round);
                check.moveToPoint(NSPoint::new(3.75, 7.6));
                check.lineToPoint(NSPoint::new(6.7, 4.8));
                check.lineToPoint(NSPoint::new(12.25, 10.9));
                check.stroke();
            }
            objc2::runtime::Bool::YES
        });
        let image =
            NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(MARK, MARK), false, &draw);
        image.setTemplate(true);
        Some(image)
    }

    fn tint(self, t: &Tokens) -> Retained<NSColor> {
        match self {
            Mark::Working => NSColor::labelColor(),
            Mark::Attention => native_color(t.colors.warning),
            Mark::Waiting | Mark::Done | Mark::Feedback => NSColor::secondaryLabelColor(),
        }
    }
}

struct UndoState {
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    accent: Cell<u32>,
    reduce_motion: Cell<bool>,
}

fn tracking(view: &NSView) {
    for area in view.trackingAreas().to_vec() {
        view.removeTrackingArea(&area);
    }
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            view.bounds(),
            NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInActiveApp
                | NSTrackingAreaOptions::InVisibleRect,
            Some(view),
            None,
        )
    };
    view.addTrackingArea(&area);
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMCoeditUndo"]
    #[ivars = UndoState]
    struct Undo;
    impl Undo {
        #[unsafe(method(updateTrackingAreas))]
        fn tracking(&self) {
            unsafe { let _: () = msg_send![super(self), updateTrackingAreas]; }
            tracking(self);
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _: &NSEvent) {
            self.ivars().hovered.set(true);
            self.update_fill();
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _: &NSEvent) {
            self.ivars().hovered.set(false);
            self.update_fill();
        }
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool { false }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool { true }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _: &NSEvent) {
            if !self.isEnabled() {
                return;
            }
            let Some(window) = self.window() else {
                return;
            };
            self.ivars().pressed.set(true);
            self.update_fill();
            self.displayIfNeeded();
            // The entire visible capsule is clickable, including the padding
            // outside the borderless NSButtonCell's title.
            let mask = NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
            let deadline = NSDate::distantFuture();
            while let Some(event) = window.nextEventMatchingMask_untilDate_inMode_dequeue(
                mask,
                Some(&deadline),
                unsafe { NSEventTrackingRunLoopMode },
                true,
            ) {
                let point = self.convertPoint_fromView(event.locationInWindow(), None);
                let inside = self.mouse_inRect(point, self.bounds());
                if event.r#type() == NSEventType::LeftMouseUp {
                    self.ivars().hovered.set(inside);
                    self.ivars().pressed.set(false);
                    self.update_fill();
                    if inside && self.isEnabled() {
                        unsafe { self.sendAction_to(self.action(), self.target().as_deref()) };
                    }
                    return;
                }
                self.ivars().hovered.set(inside);
                self.ivars().pressed.set(inside);
                self.update_fill();
                self.displayIfNeeded();
            }
            self.ivars().pressed.set(false);
            self.update_fill();
        }
        #[unsafe(method(highlight:))]
        fn highlight(&self, highlighted: objc2::runtime::Bool) {
            unsafe { let _: () = msg_send![super(self), highlight: highlighted]; }
            self.ivars().pressed.set(highlighted.as_bool());
            self.update_fill();
        }
    }
);

impl Undo {
    fn update_fill(&self) {
        if let Some(layer) = self.layer() {
            let state = self.ivars();
            let alpha = if state.pressed.get() {
                0.28
            } else if state.hovered.get() {
                0.16
            } else {
                0.
            };
            let color = native_color(state.accent.get()).colorWithAlphaComponent(alpha);
            let scale = if state.pressed.get() && !state.reduce_motion.get() { 0.96 } else { 1. };
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setBackgroundColor(Some(&color.CGColor()));
            layer.setTransform(objc2_quartz_core::CATransform3D::new_scale(scale, scale, 1.));
            CATransaction::commit();
        }
    }
}

pub(super) struct Views {
    tokens: RefCell<Tokens>,
    status: RefCell<Option<AgentStatus>>,
    content: RefCell<Content>,
    layout: RefCell<Layout>,
    width: Cell<f64>,
    motion: Cell<Option<(Instant, Analytic)>>,
    mark: Cell<Option<Mark>>,
    marker: Retained<NSImageView>,
    label: Retained<NSTextField>,
    steer: Retained<NSButton>,
    undo: Retained<Undo>,
    pause: Retained<NSButton>,
    stop: Retained<NSButton>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMCoeditPresence"]
    #[ivars = Views]
    pub(super) struct CoeditPresence;
    impl CoeditPresence {
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool { false }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic(&self) -> NSSize {
            NSSize::new(self.ivars().width.get(), HEIGHT)
        }
        #[unsafe(method(layout))]
        fn layout(&self) {
            unsafe { let _: () = msg_send![super(self), layout]; }
            let width = self.bounds().size.width;
            if width > 0. && width != self.ivars().layout.borrow().width {
                self.refresh(width);
            }
        }
        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            // The badge's hairline capsule; the glass is the toolbar's.
            if let Some((r, badge)) = &self.ivars().layout.borrow().badge {
                // Inset the stroke so the measured capsule includes the full 1 pt.
                let border = NSInsetRect(*r, 0.5, 0.5);
                let shape = capsule(border, border.size.height / 2.);
                NSColor::secondaryLabelColor()
                    .colorWithAlphaComponent(0.55)
                    .setStroke();
                shape.setLineWidth(1.);
                shape.stroke();
                draw_centered(badge, *r);
            }
        }
    }
);

impl CoeditPresence {
    pub(super) fn new(mtm: MainThreadMarker, target: &Target, t: &Tokens) -> Retained<Self> {
        let configure = |button: &NSButton, tag| {
            button.setTag(tag);
            unsafe {
                button.setTarget(Some(target));
                button.setAction(Some(sel!(coedit:)));
            }
        };
        let steer = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(""), None, None, mtm)
        };
        configure(&steer, 0);
        steer.setBordered(false);
        steer.setTransparent(true);
        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(FONT)));
        label.setTextColor(Some(&NSColor::labelColor()));
        label.setLineBreakMode(NSLineBreakMode::ByClipping);
        label.setWantsLayer(true);
        label.setAccessibilityElement(false);
        let undo: Retained<Undo> = unsafe {
            msg_send![super(Undo::alloc(mtm).set_ivars(UndoState {
                hovered: Cell::new(false), pressed: Cell::new(false), accent: Cell::new(t.colors.accent),
                reduce_motion: Cell::new(t.accessibility.reduce_motion),
            })), initWithFrame: NSRect::ZERO]
        };
        configure(&undo, 1);
        undo.setBordered(false);
        undo.setButtonType(NSButtonType::MomentaryPushIn);
        undo.setAlignment(NSTextAlignment::Center);
        undo.setWantsLayer(true);
        if let Some(layer) = undo.layer() {
            layer.setCornerRadius(UNDO_HEIGHT / 2.);
        }
        undo.setAccessibilityLabel(Some(&NSString::from_str("Undo Agent Turn")));
        // The toolbar's own buttons: its bezel only under the pointer, the
        // glyphs in the secondary ink.
        let action = |tag, glyph: &str, name: &str| {
            let image = crate::icons::glyph(glyph)
                .and_then(|g| glyph_image(g, ACTION_GLYPH, name))
                .unwrap_or_else(|| symbol(glyph, name));
            image.setTemplate(true);
            let b = unsafe {
                NSButton::buttonWithImage_target_action(&image, None, None, mtm)
            };
            configure(&b, tag);
            b.setBezelStyle(NSBezelStyle::Toolbar);
            b.setShowsBorderOnlyWhileMouseInside(true);
            b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            let name = NSString::from_str(name);
            b.setToolTip(Some(&name));
            b.setAccessibilityLabel(Some(&name));
            b
        };
        let pause = action(2, "pause.fill", "Pause or Resume Agent");
        let stop = action(3, "composer.stop", "Stop Agent");
        let marker = NSImageView::new(mtm);
        marker.setAccessibilityElement(false);
        marker.setImageScaling(NSImageScaling::ScaleNone);
        let content = Content::new(&AgentStatus::default(), t);
        let view: Retained<Self> = unsafe {
            msg_send![super(Self::alloc(mtm).set_ivars(Views {
                tokens: RefCell::new(t.clone()), status: RefCell::new(None),
                layout: RefCell::new(content.layout(MIN_WIDTH)), content: RefCell::new(content),
                width: Cell::new(MIN_WIDTH), motion: Cell::new(None), mark: Cell::new(None),
                marker, label, steer, undo, pause, stop,
            })), initWithFrame: rect(0., 0., MIN_WIDTH, HEIGHT)]
        };
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.setContentHuggingPriority_forOrientation(
            750.,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let v = view.ivars();
        for child in [
            &*v.marker as &NSView,
            &*v.label,
            &*v.steer,
            &*v.undo,
            &*v.pause,
            &*v.stop,
        ] {
            view.addSubview(child);
        }
        v.undo.setHidden(true);
        view
    }

    pub(super) fn set_status(&self, status: &AgentStatus, t: &Tokens, force: bool) {
        let v = self.ivars();
        let mut old = v.status.borrow_mut();
        let first = old.is_none();
        let update = force
            || old.as_ref().is_none_or(|before| {
                before.working != status.working
                    || before.additional_runs != status.additional_runs
                    || before.undo_available != status.undo_available
                    || copy(before) != copy(status)
            });
        *old = Some(status.clone());
        drop(old);
        if !update {
            return;
        }
        if force {
            *v.tokens.borrow_mut() = t.clone();
            v.undo.ivars().accent.set(t.colors.accent);
            v.undo.ivars().reduce_motion.set(t.accessibility.reduce_motion);
            v.undo.update_fill();
            v.mark.set(None);
        }
        let content = Content::new(status, t);
        let preferred = content.preferred_width();
        let label = if status.additional_runs > 0 {
            format!(
                "{}, {} additional active runs",
                content.text, status.additional_runs
            )
        } else {
            content.text.clone()
        };
        v.steer
            .setAccessibilityLabel(Some(&NSString::from_str(&label)));
        // A new line cross-fades in where the old one stood.
        let changed = v.content.borrow().text != content.text;
        if changed && !first && !t.accessibility.reduce_motion && !self.isHidden()
            && let Some(layer) = v.label.layer()
        {
            let fade = CATransition::new();
            unsafe {
                fade.setType(kCATransitionFade);
            }
            fade.setDuration(TEXT_SECONDS);
            layer.addAnimation_forKey(&fade, Some(&NSString::from_str("text")));
        }
        v.label.setStringValue(&NSString::from_str(&content.text));
        let resume = status.paused;
        let glyph = if resume { "play.fill" } else { "pause.fill" };
        if let Some(image) = crate::icons::glyph(glyph)
            .and_then(|g| glyph_image(g, ACTION_GLYPH, "Pause or Resume Agent"))
        {
            image.setTemplate(true);
            v.pause.setImage(Some(&image));
        }
        *v.content.borrow_mut() = content;
        if v.content.borrow().undo.is_none() {
            v.undo.ivars().hovered.set(false);
            v.undo.ivars().pressed.set(false);
            v.undo.update_fill();
        }
        self.resize_to(preferred, first || t.accessibility.reduce_motion);
        self.refresh(self.available_width());
    }

    /// The mark for `status`; while the run works it breathes with `phase`
    /// (seconds), 0 holding it at full ink.
    pub(super) fn paint_marker(&self, status: &AgentStatus, phase: f64, t: &Tokens) {
        let v = self.ivars();
        let mark = Mark::of(status);
        if v.mark.get() != Some(mark) {
            v.mark.set(Some(mark));
            v.marker.setImage(mark.image().as_deref());
            v.marker.setContentTintColor(Some(&mark.tint(t)));
        }
        let frame = v.layout.borrow().mark;
        if v.marker.frame() != frame {
            v.marker.setFrame(frame);
        }
        let alpha = if mark == Mark::Working && !t.accessibility.reduce_motion {
            0.7 + 0.3 * (phase * std::f64::consts::PI).cos()
        } else {
            1.
        };
        v.marker.setAlphaValue(alpha);
    }

    fn available_width(&self) -> f64 {
        let bounds = self.bounds().size.width;
        if unsafe { self.superview() }.is_some() && bounds > 0. {
            bounds
        } else {
            self.ivars().width.get()
        }
    }

    fn refresh(&self, width: f64) {
        let v = self.ivars();
        let content = v.content.borrow();
        let next = content.layout(width);
        let working = content.working;
        let size = v.label.fittingSize();
        v.label.setFrame(centered(
            next.text_x - TEXT_INSET,
            next.shown + 2. * TEXT_INSET,
            size.height,
        ));
        crate::glass_bar::fade_end(&v.label, next.cut());
        v.marker.setFrame(next.mark);
        // The native button covers the mark and the line (Steer).
        let end = next.actions.map_or(width, |r| r.origin.x);
        v.steer.setHidden(!working);
        v.steer.setFrame(centered(0., end, HEIGHT));
        v.undo.setHidden(next.undo.is_none());
        v.undo.setEnabled(next.undo.is_some());
        if let Some((r, title)) = &next.undo {
            v.undo.setFrame(*r);
            v.undo.setAttributedTitle(title);
        }
        v.pause.setHidden(next.actions.is_none());
        v.stop.setHidden(next.actions.is_none());
        if let Some(r) = next.actions {
            v.pause.setFrame(rect(r.origin.x, r.origin.y, ACTION, r.size.height));
            v.stop.setFrame(rect(r.origin.x + ACTION, r.origin.y, ACTION, r.size.height));
        }
        drop(content);
        *v.layout.borrow_mut() = next;
        self.setNeedsDisplay(true);
    }

    fn apply_width(&self, width: f64) {
        if self.ivars().width.replace(width) != width {
            self.invalidateIntrinsicContentSize();
            self.setNeedsLayout(true);
            // AppKit owns this view hierarchy on the main thread.
            if let Some(parent) = unsafe { self.superview() } {
                parent.setNeedsLayout(true);
            } else {
                self.setFrameSize(NSSize::new(width, HEIGHT));
            }
        }
    }

    fn resize_to(&self, target: f64, snap: bool) {
        let v = self.ivars();
        if snap {
            v.motion.set(None);
            self.apply_width(target);
            return;
        }
        let previous = v.motion.get();
        if previous.map_or(v.width.get(), |(_, spring)| spring.target) == target {
            return;
        }
        let velocity = previous.map_or(0., |(start, spring)| {
            spring.sample(start.elapsed().as_secs_f64() * 2.).1
        });
        let spring = Preset::Layout.spring(&v.tokens.borrow().motion);
        v.motion.set(Some((
            Instant::now(),
            Analytic {
                from: v.width.get(),
                velocity,
                target,
                mass: 1.,
                stiffness: spring.stiffness as f64,
                damping: spring.damping as f64,
            },
        )));
        if previous.is_some() {
            return;
        }
        let weak = objc2::rc::Weak::new(self);
        let tick = block2::RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            if !weak.load().is_some_and(|view| view.step_width()) {
                unsafe {
                    timer.as_ref().invalidate();
                }
            }
        });
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(1. / 60., true, &tick) };
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }

    fn step_width(&self) -> bool {
        let Some((start, spring)) = self.ivars().motion.get() else {
            return false;
        };
        let elapsed = start.elapsed().as_secs_f64();
        if elapsed >= SIZE_SECONDS {
            self.ivars().motion.set(None);
            self.apply_width(spring.target);
            return false;
        }
        self.apply_width(spring.sample(2. * elapsed).0.clamp(MIN_WIDTH, MAX_WIDTH));
        true
    }
}
