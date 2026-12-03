//! A floating glass pill of quiet actions over a panel, in the toolbar's own
//! material and grammar: the system's Liquid Glass capsule, a label in the
//! label ink and the toolbar's momentary segments (its symbols at its size,
//! text segments in its type). A surface raises one while something waits
//! on the person (the timeline's change bar). The system draws, tracks and
//! focuses it; GPUI only places it (`NativeControlSlot`).
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::rc::Rc;

use crate::native_control::SegmentedControl;

/// Room round the capsule inside the slot, so the system's glass edge and
/// shadow are never clipped by the slot's wrapper.
pub const MARGIN: f64 = 10.;
/// The capsule's inset round its segments (the toolbar platter's) and the
/// label's lead.
const INSET: f64 = 4.;
const LEAD: f64 = 14.;
/// A symbol segment's width: the toolbar's.
const SYMBOL_SEGMENT: f64 = 34.;

/// One segment: an SF Symbol (or vendored glyph) with its name, or a title.
pub enum Item<'a> {
    Symbol(&'a str, &'a str),
    Text(&'a str),
}

struct TargetState {
    sender: async_channel::Sender<usize>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMGlassBarTarget"]
    #[ivars = TargetState]
    struct Target;
    unsafe impl NSObjectProtocol for Target {}
    impl Target {
        #[unsafe(method(act:))]
        fn act(&self, sender: &AnyObject) {
            let index: isize = unsafe { msg_send![sender, selectedSegment] };
            if index >= 0 {
                let _ = self.ivars().sender.try_send(index as usize);
            }
        }
    }
);

pub struct GlassBar {
    root: Retained<NSView>,
    glass: Retained<NSView>,
    label: Retained<NSTextField>,
    segments: Retained<SegmentedControl>,
    slot: Rc<NativeControlSlot>,
    _target: Retained<Target>,
    text: String,
    size: (f64, f64),
}
/// A segment was pressed: its index.
impl EventEmitter<usize> for GlassBar {}

impl GlassBar {
    pub fn new(
        label: &str,
        items: &[Item<'_>],
        identifier: &str,
        t: &pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::AppKit(handle) =
            HasWindowHandle::window_handle(window).unwrap().as_raw()
        else {
            unreachable!()
        };
        let gpui: Retained<NSView> =
            unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
        let mtm = MainThreadMarker::new().unwrap();
        let (tx, rx) = async_channel::bounded(8);
        let target: Retained<Target> = unsafe {
            msg_send![super(Target::alloc(mtm).set_ivars(TargetState { sender: tx })), init]
        };
        // The toolbar's segments: momentary, its symbols, its widths.
        let segments = SegmentedControl::new(mtm, NSControlSize::Regular, items.len());
        segments.setTrackingMode(NSSegmentSwitchTracking::Momentary);
        unsafe {
            segments.setTarget(Some(&target));
            segments.setAction(Some(sel!(act:)));
        }
        for (i, item) in items.iter().enumerate() {
            let i = i as isize;
            match *item {
                Item::Symbol(symbol, name) => {
                    let image = crate::native::toolbar_symbol(symbol, name, t);
                    segments.set_segment_image(i, &image, name);
                    segments.setToolTip_forSegment(Some(&NSString::from_str(name)), i);
                    segments.setWidth_forSegment(SYMBOL_SEGMENT, i);
                    segments.setImageScaling_forSegment(NSImageScaling::ScaleNone, i);
                }
                Item::Text(title) => {
                    segments.setLabel_forSegment(&NSString::from_str(title), i);
                }
            }
        }
        segments.setSelectedSegment(-1);
        segments.setAccessibilityIdentifier(Some(&NSString::from_str(identifier)));
        segments.sizeToFit();
        let text = NSTextField::labelWithString(&NSString::from_str(label), mtm);
        text.setFont(Some(&NSFont::systemFontOfSize(t.typography.body as f64)));
        text.setTextColor(Some(&NSColor::labelColor()));
        text.setLineBreakMode(NSLineBreakMode::ByClipping);
        let glass: Retained<NSView> =
            if objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some() {
                let v = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), NSRect::ZERO);
                let body = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
                v.setContentView(Some(&body));
                Retained::into_super(v)
            } else {
                let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), NSRect::ZERO);
                v.setMaterial(NSVisualEffectMaterial::HUDWindow);
                v.setState(NSVisualEffectState::Active);
                v.setWantsLayer(true);
                Retained::into_super(v)
            };
        let body = crate::native::contents(&glass);
        body.addSubview(&text);
        body.addSubview(&segments);
        let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        root.addSubview(&glass);
        let slot = Rc::new(NativeControlSlot::new(&gpui, root.clone()));
        cx.spawn(async move |this, cx| {
            while let Ok(index) = rx.recv().await {
                if this.update(cx, |_, cx| cx.emit(index)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut bar = Self {
            root,
            glass,
            label: text,
            segments,
            slot,
            _target: target,
            text: String::new(),
            size: (0., 0.),
        };
        bar.set_label(label);
        bar
    }
    /// The label's text; the capsule fits it.
    pub fn set_label(&mut self, label: &str) {
        if self.text == label && self.size.0 > 0. {
            return;
        }
        self.text = label.to_owned();
        self.label.setStringValue(&NSString::from_str(label));
        self.label.setAccessibilityLabel(Some(&NSString::from_str(label)));
        let text = self.label.fittingSize();
        let seg = self.segments.frame().size;
        let height = seg.height + 2. * INSET;
        let width = LEAD + text.width.ceil() + LEAD / 2. + seg.width + INSET;
        self.size = (width, height);
        let glass = NSRect::new(NSPoint::new(MARGIN, MARGIN), NSSize::new(width, height));
        self.root.setFrameSize(NSSize::new(width + 2. * MARGIN, height + 2. * MARGIN));
        self.glass.setFrame(glass);
        if let Some(v) = self.glass.downcast_ref::<NSGlassEffectView>() {
            v.setCornerRadius(height / 2.);
        } else if let Some(layer) = self.glass.layer() {
            layer.setCornerRadius(height / 2.);
            layer.setMasksToBounds(true);
        }
        let body = crate::native::contents(&self.glass);
        body.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
        self.label.setFrame(NSRect::new(
            NSPoint::new(LEAD, ((height - text.height) / 2.).round()),
            text,
        ));
        self.segments.setFrameOrigin(NSPoint::new(width - INSET - seg.width, INSET));
    }
    /// The slot's size: the capsule and its margin all round.
    pub fn size(&self) -> (f32, f32) {
        ((self.size.0 + 2. * MARGIN) as f32, (self.size.1 + 2. * MARGIN) as f32)
    }
    /// The capsule's height.
    pub fn height(&self) -> f32 {
        self.size.1 as f32
    }
}

impl Render for GlassBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let slot = self.slot.clone();
        let (w, h) = self.size();
        div().id("glass-bar").w(px(w)).h(px(h)).child(
            canvas(
                |_, _, _| (),
                move |painted, _, window, _| {
                    slot.stage_alpha(1.);
                    match crate::slot_stage::place(painted, window.content_mask(), window) {
                        crate::slot_stage::Place::Window { bounds, clip, fade } => {
                            slot.stage_with_scroll_fade(bounds, clip, fade)
                        }
                        crate::slot_stage::Place::Region { id, bounds, clip } => {
                            slot.stage_in_region(id, bounds, clip)
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}
