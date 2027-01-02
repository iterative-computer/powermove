//! The visual pickers' pictures ([`svg`]) as AppKit draws them, the selected
//! one ringed by the shared selection ring (`ring::Ring`), the plan cards' too.
use super::ring::Ring;
pub(super) use crate::settings_window::form::previews::svg;
use objc2::rc::Retained;
use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSImage};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize};
use pm_design::{Colors, Scheme, Settings};
use pm_shell::appkit::native_color_alpha;

fn tokens(scheme: Scheme) -> Settings {
    Settings::of(scheme)
}

/// The tile with the ring's room around it on every side.
pub(super) fn image_size() -> NSSize {
    let s = tokens(Scheme::Dark);
    let m = Ring::of(&s).margin();
    NSSize::new(
        s.picker_width as f64 + 2. * m,
        s.picker_height as f64 + 2. * m,
    )
}

/// The option's picture for whichever appearance draws it, ringed when
/// `selected`: AppKit asks at draw time, so a change of appearance redraws
/// it right.
pub(super) fn image(kind: &str, option: &str, selected: bool) -> Option<Retained<NSImage>> {
    let size = image_size();
    let s = tokens(Scheme::Dark);
    let ring = Ring::of(&s);
    let m = ring.margin();
    let tile = NSRect::new(
        NSPoint::new(m, m),
        NSSize::new(s.picker_width as f64, s.picker_height as f64),
    );
    let light = pm_shell::settings_window::svg_image(&svg(kind, option, false), tile.size)?;
    let dark = pm_shell::settings_window::svg_image(&svg(kind, option, true), tile.size)?;
    let radius = s.picker_radius as f64;
    let draw = block2::RcBlock::new(move |_: NSRect| -> objc2::runtime::Bool {
        let names = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
        let dark_now = NSAppearance::currentDrawingAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&names))
            .is_some_and(|name| &*name == names[1]);
        (if dark_now { &dark } else { &light }).drawInRect(tile);
        if selected {
            let scheme = if dark_now {
                Scheme::Dark
            } else {
                Scheme::Light
            };
            let accent = native_color_alpha(Colors::of(scheme).accent, 1.);
            ring.stroke(&pm_shell::scale().radius, tile, radius, &accent);
        }
        objc2::runtime::Bool::YES
    });
    Some(NSImage::imageWithSize_flipped_drawingHandler(
        size, false, &draw,
    ))
}
