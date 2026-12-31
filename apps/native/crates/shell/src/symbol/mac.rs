//! The system's own symbols, for the names no bundled glyph stands for.
use super::Weight;
use gpui::RenderImage;
use objc2::AnyThread;
use objc2_app_kit::*;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::sync::Arc;

pub(super) fn system(
    name: &str,
    points: f32,
    weight: Weight,
    color: u32,
    scale: f32,
) -> Option<Arc<RenderImage>> {
    let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let w = match weight {
        Weight::Regular => unsafe { NSFontWeightRegular },
        Weight::Medium => unsafe { NSFontWeightMedium },
        Weight::Semibold => unsafe { NSFontWeightSemibold },
    };
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(points as f64, w);
    let symbol = symbol.imageWithSymbolConfiguration(&config)?;
    // Square canvas of the point size; the symbol is centred in it (SF Symbols
    // are drawn on a square template grid at their point size).
    let side = (points * scale).ceil().max(1.) as isize;
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            side,
            side,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            side * 4,
            32,
        )?
    };
    // Token colours are sRGB; tag the bitmap so they are not colour-matched away.
    let rep = rep.bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    let size = symbol.size();
    let canvas = side as f64;
    // Fit the symbol's own bounds (it may be wider than tall) into the canvas.
    let fit = (canvas / (size.width * scale as f64))
        .min(canvas / (size.height * scale as f64))
        .min(1.);
    let (dw, dh) = (
        size.width * scale as f64 * fit,
        size.height * scale as f64 * fit,
    );
    let r = NSRect::new(
        NSPoint::new((canvas - dw) / 2., (canvas - dh) / 2.),
        NSSize::new(dw, dh),
    );
    symbol.drawInRect(r);
    crate::appkit::native_color(color).set();
    NSRectFillUsingOperation(
        NSRect::new(NSPoint::ZERO, NSSize::new(canvas, canvas)),
        NSCompositingOperation::SourceAtop,
    );
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    let len = (side * side * 4) as usize;
    let mut pixels = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
    // Premultiplied RGBA → straight BGRA (GPUI's sprite format).
    for p in pixels.chunks_exact_mut(4) {
        let a = p[3];
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
            }
        }
        p.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(side as u32, side as u32, pixels)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}
