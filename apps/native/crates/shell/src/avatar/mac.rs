//! A person's picture as AppKit has it.
use super::*;
use crate::settings_window::bitmap_image;
use objc2::{AnyThread as _, MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityImageRole, NSAttributedStringNSStringDrawing as _, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace,
    NSFont, NSFontAttributeName, NSFontWeightSemibold, NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSImageView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSPoint, NSRect, NSSize, NSString};

/// "+1": the square after the faces, for those a stack doesn't show.
pub(super) fn more(people: usize, side: u32) -> Option<Pixmap> {
    let mut out = Pixmap::new(side, side)?;
    let s = side as f32;
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    // Of its own, so white reads on it whatever it stands on.
    paint.set_color_rgba8(104, 100, 95, 255);
    out.fill_path(&square(0., 0., s, s * CORNER)?, &paint, FillRule::Winding, Transform::identity(), None);
    let said = NSString::from_str(&format!("+{people}"));
    let written = |points: f64| {
        let font = NSFont::systemFontOfSize_weight(points, unsafe { NSFontWeightSemibold });
        let white = NSColor::whiteColor();
        let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
        let values: [&AnyObject; 2] = [font.as_ref(), white.as_ref()];
        let how = NSDictionary::from_slices(&keys, &values);
        unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &said, Some(&how)) }
    };
    let (points, room) = (f64::from(side) * 0.56, f64::from(side) * 0.84);
    let mut text = written(points);
    if text.size().width > room {
        text = written(points * room / text.size().width);
    }
    let mut data = out.data_mut().as_mut_ptr();
    // Over the square's own pixels, which stay where they are until it is done.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), &mut data, side as isize, side as isize, 8, 4, true, false, NSDeviceRGBColorSpace, side as isize * 4, 32,
        )?
    };
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    let size = text.size();
    text.drawAtPoint(NSPoint::new((f64::from(side) - size.width) / 2., (f64::from(side) - size.height) / 2.));
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    Some(out)
}
type Key = (Vec<Avatar>, u32);
/// The stack of `of` at `side` points; one of one is that person's picture.
pub fn image(of: &[Avatar], side: f64) -> Retained<NSImage> {
    thread_local!(static DRAWN: RefCell<HashMap<Key, Retained<NSImage>>> = RefCell::default());
    let key = (of.to_vec(), (side * 4.) as u32);
    if let Some(image) = DRAWN.with(|drawn| drawn.borrow().get(&key).cloned()) {
        return image;
    }
    let size = NSSize::new(width(of.len(), side), side);
    let image = bitmap_image(size, |scale| stack(of, side, scale)).unwrap_or_default();
    if missing(of).is_empty() {
        DRAWN.with(|drawn| drawn.borrow_mut().insert(key, image.clone()));
    }
    image
}
/// The stack as a view, read out as the people's names.
pub fn view(of: &[Person], side: f64, mtm: MainThreadMarker) -> Retained<NSImageView> {
    let avatars: Vec<Avatar> = of.iter().map(|one| one.avatar.clone()).collect();
    let view = NSImageView::imageViewWithImage(&image(&avatars, side), mtm);
    view.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width(of.len(), side), side)));
    let names: Vec<&str> = of.iter().map(|one| one.name.as_str()).collect();
    let names = NSString::from_str(&names.join(", "));
    view.setAccessibilityElement(true);
    view.setAccessibilityRole(Some(unsafe { NSAccessibilityImageRole }));
    view.setAccessibilityLabel(Some(&names));
    view.setToolTip(Some(&names));
    view
}
