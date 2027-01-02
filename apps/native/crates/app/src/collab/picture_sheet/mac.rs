//! What the Mac's sheet has of its own: its grid of pictures, and the photo
//! that AppKit reads.
use super::{APART, Chosen, FACE, NOT, TOO_MUCH};
use crate::{collab::choices::Choices, dialogs::sheet_layout::native::Sheet, sheets::OpenSheet};
use objc2::{AnyThread as _, MainThreadMarker, MainThreadOnly as _, rc::Retained};
use objc2_app_kit::{
    NSAccessibility as _, NSBitmapImageFileType, NSBitmapImageRep, NSColorSpace, NSCompositingOperation, NSDeviceRGBColorSpace,
    NSGraphicsContext, NSImage, NSImageView, NSUserInterfaceItemIdentification as _, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pm_cloud_client::{PHOTO_BYTES, PHOTO_SIDE};
use pm_shell::avatar::{self, Avatar};
use std::path::Path;

/// The sheet's one block, on a grid of its own: the picture as it will be,
/// three across, over the colours, and beside them the faces.
pub(super) struct Block {
    large: Retained<NSImageView>,
    faces: Retained<Choices>,
    colours: Retained<Choices>,
}
impl Block {
    /// Puts it on `sheet`.
    pub(super) fn on(sheet: &mut Sheet, still: bool) -> Self {
        let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
        let gap = f64::from(pm_shell::scale().space.sm);
        let all = |kind, all: &[&'static str], across| {
            Choices::new(kind, all, (FACE, gap), across, avatar::corner(FACE), still, mtm)
        };
        let faces = all(("face", "Face"), &avatar::faces().collect::<Vec<_>>(), 5);
        let colours = all(("colour", "Color"), &avatar::colours().collect::<Vec<_>>(), 3);
        let side = colours.frame().size.width;
        let large = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            NSRect::new(NSPoint::new(0., colours.frame().size.height + gap), NSSize::new(side, side)),
        );
        large.setAccessibilityLabel(Some(&NSString::from_str("Your picture")));
        let size = NSSize::new(side + APART + faces.frame().size.width, faces.frame().size.height);
        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, size));
        faces.setFrameOrigin(NSPoint::new(side + APART, 0.));
        view.addSubview(&large);
        view.addSubview(&colours);
        view.addSubview(&faces);
        for button in faces.buttons().iter().chain(colours.buttons()) {
            let id = button.identifier().map(|id| id.to_string()).unwrap_or_default();
            sheet.controls.insert(id, button.clone().into_super());
        }
        sheet.own(&view);
        Self { large, faces, colours }
    }
    /// The arrow keys choose a face from the start.
    pub(super) fn first(&self, open: &OpenSheet) {
        open.sheet.window.makeFirstResponder(Some(&self.faces));
    }
    pub(super) fn show_large(&self, picture: Avatar) {
        self.large.setImage(Some(&avatar::image(&[picture], self.large.frame().size.width)));
    }
    /// Has every one show what pressing it gives.
    pub(super) fn show(&self, chosen: &Chosen) {
        self.show_large(chosen.shown());
        let at = |mut all: Box<dyn Iterator<Item = &'static str>>, one: &str| {
            all.position(|name| name == one).filter(|_| chosen.drawn)
        };
        let image = |avatar| avatar::image(&[avatar], FACE);
        self.faces.show(avatar::faces().map(|face| image(chosen.face(face))), at(Box::new(avatar::faces()), &chosen.face));
        self.colours.show(
            avatar::colours().map(|colour| image(chosen.colour(colour))),
            at(Box::new(avatar::colours()), &chosen.colour),
        );
    }
}
/// The middle of the photo at `path`, as large as the cloud keeps one, and
/// nothing else the file says.
pub(super) fn photo(path: &Path) -> Result<Vec<u8>, &'static str> {
    let file = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&path.to_string_lossy())).ok_or(NOT)?;
    let size = file.size();
    let short = size.width.min(size.height);
    if short <= 0. {
        return Err(NOT);
    }
    let side = PHOTO_SIDE as isize;
    let rep: Option<Retained<NSBitmapImageRep>> = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), side, side, 8, 4, true, false, NSDeviceRGBColorSpace, 0, 0,
        )
    };
    let rep = rep.and_then(|rep| rep.bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace())).ok_or(NOT)?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).ok_or(NOT)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    context.setImageInterpolation(objc2_app_kit::NSImageInterpolation::High);
    let middle = NSRect::new(NSPoint::new((size.width - short) / 2., (size.height - short) / 2.), NSSize::new(short, short));
    let whole = NSRect::new(NSPoint::ZERO, NSSize::new(side as f64, side as f64));
    file.drawInRect_fromRect_operation_fraction(whole, middle, NSCompositingOperation::Copy, 1.);
    NSGraphicsContext::restoreGraphicsState_class();
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) };
    let png = png.ok_or(NOT)?.to_vec();
    if png.len() > PHOTO_BYTES { Err(TOO_MUCH) } else { Ok(png) }
}
