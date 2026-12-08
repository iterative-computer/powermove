//! A floating glass pill of quiet actions over a panel, in the toolbar's own
//! material and grammar: the system's Liquid Glass capsule at the toolbar
//! pill's height, a label in the label ink and the toolbar's buttons (its
//! bezel only under the pointer, its symbols at its size, titles in its
//! type). A surface raises one while something waits
//! on the person (the timeline's change bar, and the card under an opened
//! cut, which adds a quieter second line). Text longer than its room fades
//! out at its end. The system draws, tracks and focuses it; GPUI only places
//! it (`NativeControlSlot`).
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::*;
use objc2_foundation::{
    NSArray, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use objc2_quartz_core::CAGradientLayer;
use std::rc::Rc;

/// Room round the capsule inside the slot, so the system's glass edge and
/// shadow are never clipped by the slot's wrapper.
pub const MARGIN: f64 = 10.;
/// The toolbar's glass pill (the tools group, the + pill), measured on
/// macOS 26: the capsule's height.
const PILL: f64 = 36.;
/// The buttons' inset from the capsule's trailing end, and the label's lead.
const INSET: f64 = 4.;
const LEAD: f64 = 14.;
/// A symbol button's width: the toolbar's tool segment.
const SYMBOL_SEGMENT: f64 = 34.;
/// How far a line's end fades when it is longer than its room (the
/// timeline's text fade).
const FADE: f64 = 20.;
/// A two-line card's text block inset, top and bottom.
const BLOCK_INSET: f64 = 7.;

/// One button: an SF Symbol (or vendored glyph) with its name, or a title.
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
        #[unsafe(method(press:))]
        fn press(&self, sender: &AnyObject) {
            let index: isize = unsafe { msg_send![sender, tag] };
            let _ = self.ivars().sender.try_send(index as usize);
        }
    }
);

/// The capsule's AppKit views, built and laid out without GPUI: the glass
/// bar places one in a GPUI slot, and the window capture's markup step
/// floats one over its overlay.
pub(crate) struct Capsule {
    pub(crate) root: Retained<NSView>,
    glass: Retained<NSView>,
    label: Retained<NSTextField>,
    /// The quieter second line (hidden while empty).
    detail: Retained<NSTextField>,
    pub(crate) controls: Retained<NSView>,
}

impl Capsule {
    /// `items` send `action` to `target`, tagged with their index.
    pub(crate) fn new(
        items: &[Item<'_>],
        identifier: &str,
        t: &pm_design::Tokens,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Self {
        // The toolbar's own buttons: its bezel, shown only under the pointer
        // (no track inside the glass), its symbols at its size; titles in
        // its type.
        let controls: Retained<NSView> = {
            let row = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
            let mut x = 0.;
            let mut height: f64 = 0.;
            for (i, item) in items.iter().enumerate() {
                let button = match *item {
                    Item::Symbol(symbol, name) => {
                        let image = crate::native::toolbar_symbol(symbol, name, t);
                        image.setTemplate(true);
                        let b = unsafe {
                            NSButton::buttonWithImage_target_action(
                                &image,
                                Some(target),
                                Some(action),
                                mtm,
                            )
                        };
                        b.setToolTip(Some(&NSString::from_str(name)));
                        b.setAccessibilityLabel(Some(&NSString::from_str(name)));
                        b
                    }
                    Item::Text(title) => unsafe {
                        NSButton::buttonWithTitle_target_action(
                            &NSString::from_str(title),
                            Some(target),
                            Some(action),
                            mtm,
                        )
                    },
                };
                button.setBezelStyle(NSBezelStyle::Toolbar);
                button.setShowsBorderOnlyWhileMouseInside(true);
                button.setTag(i as isize);
                button.sizeToFit();
                let mut size = button.frame().size;
                if matches!(item, Item::Symbol(..)) {
                    size.width = size.width.max(SYMBOL_SEGMENT);
                }
                button.setFrame(NSRect::new(NSPoint::new(x, 0.), size));
                x += size.width;
                height = height.max(size.height);
                row.addSubview(&button);
            }
            row.setFrameSize(NSSize::new(x, height));
            row.setAccessibilityIdentifier(Some(&NSString::from_str(identifier)));
            row
        };
        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(t.typography.body as f64)));
        label.setTextColor(Some(&NSColor::labelColor()));
        label.setLineBreakMode(NSLineBreakMode::ByClipping);
        let detail = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        detail.setFont(Some(&NSFont::systemFontOfSize(t.typography.minimum as f64)));
        detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
        detail.setLineBreakMode(NSLineBreakMode::ByClipping);
        detail.setHidden(true);
        let glass: Retained<NSView> = if objc2::runtime::AnyClass::get(c"NSGlassEffectView")
            .is_some()
        {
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
        body.addSubview(&label);
        body.addSubview(&detail);
        body.addSubview(&controls);
        let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        root.addSubview(&glass);
        Self {
            root,
            glass,
            label,
            detail,
            controls,
        }
    }

    /// Sets the lines (the detail in `color`, 0xRRGGBB, or the secondary
    /// label colour) and fits the capsule to them, the text no wider than
    /// `room`; the capsule's size (the root adds [`MARGIN`] all round).
    pub(crate) fn set_lines(
        &self,
        label: &str,
        detail: &str,
        color: Option<u32>,
        room: f64,
    ) -> (f64, f64) {
        self.label.setStringValue(&NSString::from_str(label));
        self.label
            .setAccessibilityLabel(Some(&NSString::from_str(label)));
        self.detail.setStringValue(&NSString::from_str(detail));
        self.detail.setHidden(detail.is_empty());
        let ink = color.map_or_else(NSColor::secondaryLabelColor, |c| {
            let f = |shift: u32| ((c >> shift) & 0xff) as f64 / 255.;
            NSColor::colorWithSRGBRed_green_blue_alpha(f(16), f(8), f(0), 1.)
        });
        self.detail.setTextColor(Some(&ink));
        self.layout(!detail.is_empty(), room)
    }

    fn layout(&self, two_lines: bool, room: f64) -> (f64, f64) {
        let lines: Vec<&Retained<NSTextField>> = if two_lines {
            vec![&self.label, &self.detail]
        } else {
            vec![&self.label]
        };
        let sizes: Vec<NSSize> = lines.iter().map(|l| l.fittingSize()).collect();
        let fitted = sizes.iter().map(|s| s.width.ceil()).fold(0., f64::max);
        let room = fitted.min(room.max(FADE * 3.));
        let block: f64 = sizes.iter().map(|s| s.height).sum();
        let seg = self.controls.frame().size;
        let height = PILL
            .max(seg.height + 2. * INSET)
            .max(block + 2. * BLOCK_INSET);
        let width = LEAD + room + LEAD / 2. + seg.width + INSET;
        let glass = NSRect::new(NSPoint::new(MARGIN, MARGIN), NSSize::new(width, height));
        self.root
            .setFrameSize(NSSize::new(width + 2. * MARGIN, height + 2. * MARGIN));
        self.glass.setFrame(glass);
        if let Some(v) = self.glass.downcast_ref::<NSGlassEffectView>() {
            v.setCornerRadius(height / 2.);
        } else if let Some(layer) = self.glass.layer() {
            layer.setCornerRadius(height / 2.);
            layer.setMasksToBounds(true);
        }
        let body = crate::native::contents(&self.glass);
        body.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
        // The lines stand as one block, centred; the first on top (the body
        // is not flipped).
        let mut y = ((height + block) / 2.).round();
        for (line, size) in lines.iter().zip(&sizes) {
            y -= size.height;
            let shown = NSSize::new(size.width.min(room), size.height);
            line.setFrame(NSRect::new(NSPoint::new(LEAD, y), shown));
            fade_end(line, size.width > room + 0.5);
        }
        self.controls.setFrameOrigin(NSPoint::new(
            width - INSET - seg.width,
            ((height - seg.height) / 2.).round(),
        ));
        (width, height)
    }

    /// The button at `index` (its tag).
    pub(crate) fn button(&self, index: usize) -> Option<Retained<NSButton>> {
        self.controls
            .subviews()
            .iter()
            .find(|v| v.tag() == index as isize)
            .and_then(|v| v.downcast::<NSButton>().ok())
    }
}

pub struct GlassBar {
    capsule: Capsule,
    slot: Rc<NativeControlSlot>,
    _target: Retained<Target>,
    text: (String, String, Option<u32>),
    /// The widest the text may stand before it fades.
    room: f64,
    size: (f64, f64),
}
/// A button was pressed: its index.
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
            msg_send![
                super(Target::alloc(mtm).set_ivars(TargetState { sender: tx })),
                init
            ]
        };
        let capsule = Capsule::new(items, identifier, t, &target, sel!(press:), mtm);
        let slot = Rc::new(NativeControlSlot::new(&gpui, capsule.root.clone()));
        cx.spawn(async move |this, cx| {
            while let Ok(index) = rx.recv().await {
                if this.update(cx, |_, cx| cx.emit(index)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut bar = Self {
            capsule,
            slot,
            _target: target,
            text: Default::default(),
            room: f64::MAX,
            size: (0., 0.),
        };
        bar.set_label(label);
        bar
    }
    /// The label's text; the capsule fits it.
    pub fn set_label(&mut self, label: &str) {
        self.set_lines(label, "", None);
    }
    /// A label and a quieter line under it (in `color`, 0xRRGGBB, or the
    /// secondary label colour); the capsule fits them.
    pub fn set_lines(&mut self, label: &str, detail: &str, color: Option<u32>) {
        let text = (label.to_owned(), detail.to_owned(), color);
        if self.text == text && self.size.0 > 0. {
            return;
        }
        self.text = text;
        self.size = self.capsule.set_lines(label, detail, color, self.room);
    }
    /// The widest the text may stand; longer text fades out at its end.
    pub fn set_text_room(&mut self, room: f64) {
        if (self.room - room).abs() > 0.5 {
            self.room = room;
            self.size = self.capsule.layout(!self.text.1.is_empty(), room);
        }
    }
    /// The slot's size: the capsule and its margin all round.
    pub fn size(&self) -> (f32, f32) {
        (
            (self.size.0 + 2. * MARGIN) as f32,
            (self.size.1 + 2. * MARGIN) as f32,
        )
    }
    /// Stages the bar where it last stood: its host's paint was replayed
    /// from cache this frame.
    pub fn keep(&self) {
        self.slot.keep();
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

/// Fades `line`'s last [`FADE`] points out when it is cut (a mask: the text
/// never moves), or shows it whole.
pub(crate) fn fade_end(line: &NSTextField, cut: bool) {
    line.setWantsLayer(true);
    let Some(layer) = line.layer() else { return };
    if !cut {
        unsafe { layer.setMask(None) };
        return;
    }
    let size = line.frame().size;
    let fade = CAGradientLayer::new();
    let (ink, clear) = (
        crate::native::mask_stop(&NSColor::blackColor()),
        crate::native::mask_stop(&NSColor::clearColor()),
    );
    unsafe {
        fade.setColors(Some(&NSArray::from_retained_slice(&[
            ink.clone(),
            ink,
            clear.clone(),
            clear,
        ])));
    }
    let from = ((size.width - FADE) / size.width.max(1.)).clamp(0., 1.);
    fade.setLocations(Some(&NSArray::from_retained_slice(
        &[0., from, 1., 1.].map(NSNumber::new_f64),
    )));
    fade.setStartPoint(NSPoint::new(0., 0.5));
    fade.setEndPoint(NSPoint::new(1., 0.5));
    fade.setFrame(NSRect::new(NSPoint::ZERO, size));
    unsafe { layer.setMask(Some(&fade)) };
}
