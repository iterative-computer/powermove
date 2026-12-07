//! An SF Symbol drawn by AppKit in its own slot above the GPUI view, so it
//! can play the system's symbol effects (bounce, pulse…) that GPUI's drawn
//! icons cannot. Staged like `NativeControl`: it scrolls and clips with the
//! element it is painted in.
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    MainThreadMarker, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_app_kit::*;
use objc2_foundation::NSString;
use std::rc::Rc;

/// How the symbol moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SymbolMotion {
    /// Still.
    None,
    /// Each layer bounces up in turn, again after a short rest.
    Bounce,
}

pub struct NativeSymbol {
    slot: Rc<NativeControlSlot>,
    width: f32,
    height: f32,
}

impl NativeSymbol {
    /// `name` is the SF Symbol, drawn at `point_size` in hierarchical shades
    /// of `color` (`0xrrggbb`); `label` is what VoiceOver reads.
    pub fn new(
        name: &str,
        point_size: f32,
        color: u32,
        motion: SymbolMotion,
        label: &str,
        window: &Window,
    ) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::AppKit(handle) =
            HasWindowHandle::window_handle(window).unwrap().as_raw()
        else {
            unreachable!()
        };
        let gpui: Retained<NSView> =
            unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
        let mtm = MainThreadMarker::new().expect("a symbol is made on the main thread");
        let view = NSImageView::new(mtm);
        view.setImageScaling(NSImageScaling::ScaleNone);
        view.setImageAlignment(NSImageAlignment::AlignCenter);
        view.setAccessibilityLabel(Some(&NSString::from_str(label)));
        let channel = |shift: u32| ((color >> shift) & 0xff) as f64 / 255.;
        let tint = NSColor::colorWithSRGBRed_green_blue_alpha(
            channel(16),
            channel(8),
            channel(0),
            1.,
        );
        let sized = NSImageSymbolConfiguration::configurationWithPointSize_weight(
            point_size as f64,
            unsafe { NSFontWeightRegular },
        );
        let shaded = NSImageSymbolConfiguration::configurationWithHierarchicalColor(&tint);
        let config = sized.configurationByApplyingConfiguration(&shaded);
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            Some(&NSString::from_str(label)),
        )
        .and_then(|image| image.imageWithSymbolConfiguration(&config));
        // Room around the glyph for a bounce to rise into.
        let (width, height) = match &image {
            Some(image) => {
                let size = image.size();
                (size.width as f32 * 1.3, size.height as f32 * 1.5)
            }
            None => (point_size, point_size),
        };
        view.setImage(image.as_deref());
        view.setFrameSize(objc2_foundation::NSSize::new(width as f64, height as f64));
        if motion == SymbolMotion::Bounce {
            unsafe { bounce(&view) };
        }
        let native: Retained<NSView> = unsafe { Retained::cast_unchecked(view) };
        Self {
            slot: Rc::new(NativeControlSlot::new(&gpui, native)),
            width,
            height,
        }
    }
}

/// A by-layer bounce that repeats with a rest between (macOS 15), or
/// repeats back to back on macOS 14. Nothing on older systems.
unsafe fn bounce(view: &NSImageView) {
    let (Some(effect_class), Some(options_class)) = (
        AnyClass::get(c"NSSymbolBounceEffect"),
        AnyClass::get(c"NSSymbolEffectOptions"),
    ) else {
        return;
    };
    unsafe {
        let effect: Option<Retained<AnyObject>> = msg_send![effect_class, bounceUpEffect];
        let Some(effect) = effect else { return };
        let effect: Option<Retained<AnyObject>> = msg_send![&*effect, effectWithByLayer];
        let Some(effect) = effect else { return };
        let options: Option<Retained<AnyObject>> =
            match AnyClass::get(c"NSSymbolEffectOptionsRepeatBehavior") {
                Some(repeat) => {
                    let behavior: Option<Retained<AnyObject>> =
                        msg_send![repeat, behaviorPeriodicWithDelay: 1.1f64];
                    match behavior {
                        Some(behavior) => {
                            msg_send![options_class, optionsWithRepeatBehavior: &*behavior]
                        }
                        None => msg_send![options_class, optionsWithRepeating],
                    }
                }
                None => msg_send![options_class, optionsWithRepeating],
            };
        let Some(options) = options else { return };
        let _: () = msg_send![view, addSymbolEffect: &*effect, options: &*options, animated: true];
    }
}

impl Render for NativeSymbol {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let slot = self.slot.clone();
        div()
            .relative()
            .w(px(self.width))
            .h(px(self.height))
            .child(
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
