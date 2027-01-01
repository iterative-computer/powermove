//! Scrollable viewport for the project and page tabs in the toolbar.
use super::{DRAG_EDGE, TabLayout, mask_stop, wheel_delta};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{NSClipView, NSColor, NSEvent, NSScrollElasticity, NSScrollView, NSView};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CAGradientLayer, CATransaction};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

#[derive(Clone, Copy, Default)]
struct ScrollPosition {
    x: f64,
    active: Option<isize>,
}
thread_local! {
    // The selected NSWindow changes when a tab is clicked; its strip
    // continues from the same horizontal offset as the outgoing window.
    static POSITIONS: RefCell<HashMap<isize, ScrollPosition>> = RefCell::default();
}

pub(super) struct ScrollState {
    fade: Retained<CAGradientLayer>,
    last_fade: Cell<Option<(NSSize, f64, f64)>>,
    wheel_fraction: Cell<f64>,
    layout: TabLayout,
    group: Cell<Option<isize>>,
    active: Option<(isize, NSRect)>,
}

define_class!(
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMShellTabScroll"]
    #[ivars = ScrollState]
    pub(super) struct TabScroll;

    impl TabScroll {
        #[unsafe(method(reflectScrolledClipView:))]
        fn reflect(&self, clip: &NSClipView) {
            unsafe { let _: () = msg_send![super(self), reflectScrolledClipView: clip]; }
            self.update_fade(clip);
            if let Some(group) = self.ivars().group.get()
                && self.window().is_some_and(|w| {
                    w.tabGroup().is_none_or(|g| g.selectedWindow().as_deref() == Some(&*w))
                })
            {
                POSITIONS.with_borrow_mut(|positions| {
                    positions.entry(group).or_default().x = clip.bounds().origin.x;
                });
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let state = self.ivars();
            if state.layout.limit() == 0. {
                unsafe { let _: () = msg_send![super(self), scrollWheel: event]; }
                return;
            }
            // Precise events already include trackpad momentum. A mouse's
            // vertical wheel also moves along the strip.
            let delta = wheel_delta(event.hasPreciseScrollingDeltas(),
                event.scrollingDeltaX(), event.scrollingDeltaY());
            let target = (self.offset() + state.wheel_fraction.get() - delta)
                .clamp(0., state.layout.limit());
            self.scroll_to(target);
            // NSClipView aligns to backing pixels. Keep the part that
            // did not move so very small trackpad deltas still add up.
            state.wheel_fraction.set(target - self.offset());
        }
    }
);

impl TabScroll {
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        layout: TabLayout,
        document: &NSView,
        active: Option<(isize, NSRect)>,
    ) -> Retained<Self> {
        let fade = CAGradientLayer::new();
        fade.setStartPoint(NSPoint::new(0., 0.5));
        fade.setEndPoint(NSPoint::new(1., 0.5));
        let scroll: Retained<Self> = unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(ScrollState {
                    fade,
                    last_fade: Cell::new(None),
                    wheel_fraction: Cell::new(0.),
                    layout,
                    group: Cell::new(None),
                    active,
                })),
                initWithFrame: frame
            ]
        };
        scroll.setDrawsBackground(false);
        scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(false);
        scroll.setHorizontalScrollElasticity(NSScrollElasticity::None);
        scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        scroll.setDocumentView(Some(document));
        scroll.setWantsLayer(true);
        if let Some(layer) = scroll.layer() {
            layer.setMasksToBounds(true);
        }
        scroll.update_fade(&scroll.contentView());
        scroll
    }

    fn update_fade(&self, clip: &NSClipView) {
        let bounds = self.bounds();
        let (left, right) = self.ivars().layout.fade(clip.bounds().origin.x);
        let Some(layer) = self.layer() else { return };
        let fade_geometry = (bounds.size, left, right);
        if self.ivars().last_fade.replace(Some(fade_geometry)) == Some(fade_geometry) {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let fade = &self.ivars().fade;
        if left > 0. || right > 0. {
            let solid = mask_stop(&NSColor::blackColor());
            let clear = mask_stop(&NSColor::clearColor());
            let near = if left > 0. {
                clear.clone()
            } else {
                solid.clone()
            };
            let far = if right > 0. { clear } else { solid.clone() };
            fade.setFrame(NSRect::new(NSPoint::ZERO, bounds.size));
            unsafe {
                fade.setColors(Some(&NSArray::from_retained_slice(&[
                    near,
                    solid.clone(),
                    solid,
                    far,
                ])));
                fade.setLocations(Some(&NSArray::from_retained_slice(&[
                    NSNumber::new_f64(0.),
                    NSNumber::new_f64(left / bounds.size.width),
                    NSNumber::new_f64(1. - right / bounds.size.width),
                    NSNumber::new_f64(1.),
                ])));
                layer.setMask(Some(fade));
            }
        } else {
            unsafe { layer.setMask(None) };
        }
        CATransaction::commit();
    }

    pub fn offset(&self) -> f64 {
        self.contentView().bounds().origin.x
    }

    fn scroll_to(&self, x: f64) {
        let x = x.clamp(0., self.ivars().layout.limit());
        if x != self.offset() {
            let clip = self.contentView();
            clip.scrollToPoint(NSPoint::new(x, 0.));
            self.reflectScrolledClipView(&clip);
        }
    }

    pub fn restore(&self, group: isize, resized: bool) {
        let previous = POSITIONS
            .with_borrow(|positions| positions.get(&group).copied())
            .unwrap_or_default();
        let active = self.ivars().active;
        let id = active.map(|(id, _)| id);
        let offset = match active {
            Some((_, frame)) if previous.active != id || resized => {
                self.ivars()
                    .layout
                    .reveal(previous.x, frame.origin.x, frame.size.width)
            }
            _ => previous.x,
        };
        self.ivars().group.set(Some(group));
        self.scroll_to(offset);
        POSITIONS.with_borrow_mut(|positions| {
            positions.insert(
                group,
                ScrollPosition {
                    x: self.offset(),
                    active: id,
                },
            );
        });
    }

    pub fn drag_step_at(&self, at: NSPoint) -> f64 {
        let local = self.convertPoint_fromView(at, None);
        let layout = self.ivars().layout;
        if !(-DRAG_EDGE..layout.viewport + DRAG_EDGE).contains(&local.x) {
            return 0.;
        }
        let by = layout.drag_step(local.x);
        let offset = self.offset();
        (offset + by).clamp(0., layout.limit()) - offset
    }

    pub fn drag_scroll(&self, by: f64) {
        self.scroll_to(self.offset() + by);
    }

    pub fn find(strip: &NSView) -> Option<Retained<Self>> {
        strip
            .subviews()
            .to_vec()
            .into_iter()
            .find_map(|v| v.downcast().ok())
    }
}
