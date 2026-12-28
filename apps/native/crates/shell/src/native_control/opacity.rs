//! Opacity's slider in Properties. AppKit still owns tracking, focus, undo and AX.
use crate::appkit::{native_color, native_color_alpha};
use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::{
    NSBezierPath, NSColorSpace, NSGradient, NSGradientDrawingOptions as Options, NSGraphicsContext,
    NSShadow,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize};

pub(super) struct Geometry {
    pub knob: NSRect,
    pub travel: f64,
    rail: NSRect,
    rtl: bool,
}

impl Geometry {
    pub fn new(bounds: NSRect, value: f64, rtl: bool) -> Self {
        let width = bounds.size.width;
        let y = bounds.origin.y + bounds.size.height * 0.5;
        let inset = 8_f64.min(width * 0.5);
        let travel = (width - 2. * inset).max(0.);
        let amount = if rtl { 1. - value } else { value }.clamp(0., 1.);
        let x = bounds.origin.x + inset + amount * travel;
        let knob = NSRect::new(NSPoint::new(x - 7., y - 7.), NSSize::new(14., 14.));
        let rail = NSRect::new(
            NSPoint::new(bounds.origin.x + if rtl { 7. } else { 1. }, y - 4.),
            NSSize::new((width - 8.).max(0.), 8.),
        );
        Self {
            knob,
            rail,
            travel,
            rtl,
        }
    }
}

fn gradient(colors: [u32; 4], stops: [f64; 4]) -> Option<Retained<NSGradient>> {
    let colors = NSArray::from_retained_slice(&colors.map(native_color));
    // SAFETY: one location per colour, ordered and valid for this call.
    unsafe {
        NSGradient::initWithColors_atLocations_colorSpace(
            NSGradient::alloc(),
            &colors,
            stops.as_ptr(),
            &NSColorSpace::sRGBColorSpace(),
        )
    }
}

/// A recessed track, the accent up to a plain white thumb.
pub(super) fn paint(g: &Geometry, light: bool, flipped: bool, pressed: bool) {
    if g.travel <= 0. {
        return;
    }
    let down = if flipped { 1. } else { -1. };
    let round = |rect, r| NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, r, r);
    let center = NSPoint::new(g.knob.origin.x + 7., g.knob.origin.y + 7.);
    let (left, right) = (g.rail.origin.x, g.rail.origin.x + g.rail.size.width);
    let mut lip = g.rail;
    lip.origin.y += down;
    native_color_alpha(0xffffff, if light { 0.8 } else { 0.06 }).setFill();
    round(lip, 4.).fill();
    let track = round(g.rail, 4.);
    native_color(if light { 0xb6b6bc } else { 0x0f0d0c }).setFill();
    track.fill();

    NSGraphicsContext::saveGraphicsState_class();
    track.addClip();
    let (from, to) = if g.rtl {
        (center.x, right)
    } else {
        (left, center.x)
    };
    NSBezierPath::bezierPathWithRect(NSRect::new(
        NSPoint::new(from, g.rail.origin.y),
        NSSize::new((to - from).max(0.), g.rail.size.height),
    ))
    .addClip();
    let colors = if light {
        [0xff943d, 0xf77f28, 0xf26b16, 0xef6410]
    } else {
        [0xff9c46, 0xff8a33, 0xff7921, 0xf66a11]
    };
    if let Some(fill) = gradient(colors, [0., 0.25, 0.5, 1.]) {
        fill.drawFromPoint_toPoint_options(
            NSPoint::new(left, center.y - 4. * down),
            NSPoint::new(left, center.y + 4. * down),
            Options::DrawsAfterEndingLocation,
        );
    }
    NSGraphicsContext::restoreGraphicsState_class();

    let knob = NSBezierPath::bezierPathWithOvalInRect(g.knob);
    NSGraphicsContext::saveGraphicsState_class();
    let shadow = NSShadow::new();
    shadow.setShadowBlurRadius(if pressed { 1. } else { 2. });
    shadow.setShadowOffset(NSSize::new(0., -1.));
    shadow.setShadowColor(Some(&native_color_alpha(0, if light { 0.24 } else { 0.5 })));
    shadow.set();
    native_color(0xffffff).setFill();
    knob.fill();
    NSGraphicsContext::restoreGraphicsState_class();

    NSGraphicsContext::saveGraphicsState_class();
    knob.addClip();
    let face = if pressed {
        [0xf0f0f3, 0xe8e8ec, 0xe0e0e5, 0xd8d8de]
    } else {
        [0xffffff, 0xf8f8fa, 0xeeeef1, 0xe1e1e6]
    };
    if let Some(face) = gradient(face, [0., 0.35, 0.7, 1.]) {
        face.drawFromPoint_toPoint_options(
            NSPoint::new(center.x, center.y - 7. * down),
            NSPoint::new(center.x, center.y + 7. * down),
            Options::DrawsAfterEndingLocation,
        );
    }
    knob.setLineWidth(1.);
    native_color_alpha(0x1a1a22, if light { 0.28 } else { 0.2 }).setStroke();
    knob.stroke();
    NSGraphicsContext::restoreGraphicsState_class();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumb_tracks_the_painted_range_in_both_directions() {
        let rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(81., 24.));
        for value in [0., 0.5, 0.965, 1.] {
            let g = Geometry::new(rect, value, false);
            let reverse = Geometry::new(rect, 1. - value, true);
            assert_eq!(g.knob.size, NSSize::new(14., 14.));
            assert_eq!(g.travel, 65.);
            assert_eq!(g.rail.size, NSSize::new(73., 8.));
            assert!((g.knob.origin.x - reverse.knob.origin.x).abs() < 1e-8);
            assert!((g.knob.origin.x - 1. - g.travel * value).abs() < 1e-8);
        }
    }
}
