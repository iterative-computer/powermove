//! Settings › Account: the picture everybody sees of this person. One of the
//! faces in one of their colours, or a photo of their own.
use super::{avatars, form::Form, person::At};
use crate::dialogs::sheet_layout::native::Sheet;
use gpui::App;
use objc2::{AnyThread as _, MainThreadMarker, MainThreadOnly as _, rc::Retained};
use objc2_app_kit::{
    NSAccessibility as _, NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSColorSpace, NSCompositingOperation, NSDeviceRGBColorSpace,
    NSGraphicsContext, NSImage, NSImageView, NSUserInterfaceItemIdentification as _, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pm_cloud_client::{NewAvatar, PHOTO_BYTES, PHOTO_SIDE};
use pm_shell::avatar::{self, Avatar};
use std::{cell::RefCell, path::Path, rc::Rc};

/// Of the picture as it will be, a face to choose, and a colour of it.
const LARGE: f64 = 64.;
const FACE: f64 = 36.;
const COLOUR: f64 = 24.;

#[derive(Clone)]
struct Chosen {
    face: String,
    colour: String,
    /// The photo, a PNG, and what it is kept as here.
    photo: Option<(String, Vec<u8>)>,
}
impl Chosen {
    fn of(now: &Avatar) -> Self {
        let first = |mut all: Box<dyn Iterator<Item = &'static str>>| all.next().unwrap_or_default().to_owned();
        let (face, colour) = match now {
            Avatar::Face { face, colour } => (face.clone(), colour.clone()),
            _ => (first(Box::new(avatar::faces())), first(Box::new(avatar::colours()))),
        };
        Self { face, colour, photo: None }
    }
    fn face(&self, face: &str) -> Avatar {
        Avatar::Face { face: face.into(), colour: self.colour.clone() }
    }
    fn colour(&self, colour: &str) -> Avatar {
        Avatar::Face { face: self.face.clone(), colour: colour.into() }
    }
    fn shown(&self) -> Avatar {
        match &self.photo {
            Some((id, _)) => Avatar::Photo { photo: id.clone() },
            None => self.face(&self.face),
        }
    }
    fn send(&self) -> NewAvatar {
        match &self.photo {
            Some((_, png)) => NewAvatar::Photo(png.clone()),
            None => NewAvatar::Face { face: self.face.clone(), colour: self.colour.clone() },
        }
    }
}

/// `all` as buttons, `across` to a row; each says `kind:name` when pressed.
fn grid(sheet: &mut Sheet, label: &str, kind: &str, all: &[&'static str], side: f64, across: usize, mtm: MainThreadMarker) {
    let gap = f64::from(pm_shell::scale().space.sm);
    let place = |n: usize| (n as f64) * (side + gap);
    let size = NSSize::new(place(across) - gap, place(all.len().div_ceil(across)) - gap);
    let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, size));
    view.widthAnchor().constraintEqualToConstant(size.width).setActive(true);
    view.heightAnchor().constraintEqualToConstant(size.height).setActive(true);
    for (n, name) in all.iter().enumerate() {
        let button = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(""), None, None, mtm) };
        button.setBordered(false);
        button.setFrame(NSRect::new(
            NSPoint::new(place(n % across), size.height - side - place(n / across)),
            NSSize::new(side, side),
        ));
        let id = format!("{kind}:{name}");
        button.setIdentifier(Some(&NSString::from_str(&id)));
        button.setAccessibilityLabel(Some(&NSString::from_str(name)));
        view.addSubview(&button);
        sheet.controls.insert(id, button.into_super());
    }
    sheet.row(label, &view);
}
/// Has every button show what pressing it gives.
fn show(sheet: &Sheet, large: &NSImageView, chosen: &Chosen) {
    large.setImage(Some(&avatar::image(&[chosen.shown()], LARGE)));
    for (id, control) in &sheet.controls {
        let Some(button) = control.downcast_ref::<NSButton>() else { continue };
        let (avatar, side) = match id.split_once(':') {
            Some(("face", face)) => (chosen.face(face), FACE),
            Some(("colour", colour)) => (chosen.colour(colour), COLOUR),
            _ => continue,
        };
        button.setImage(Some(&avatar::image(&[avatar], side)));
    }
}
/// The middle of the photo at `path`, as large as the cloud keeps one, and
/// nothing else the file says.
fn photo(path: &Path) -> Result<Vec<u8>, &'static str> {
    const NOT: &str = "That file isn’t a picture Powermove can read.";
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
    if png.len() > PHOTO_BYTES { Err("That picture is too detailed to keep this small. Try another.") } else { Ok(png) }
}

impl crate::session::Controller {
    pub(crate) fn account_picture(&mut self, cx: &mut gpui::Context<Self>) {
        let at = At { window: self.settings_window(cx), ..self.at() };
        cx.defer(move |cx| open(at, cx));
    }
}
/// Asks which picture the account has from here on.
pub fn open(at: At, cx: &mut App) {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let mut sheet = Sheet::new("Your Picture", &at.tokens, false, mtm);
    sheet.line("Everyone you work with sees it.", at.tokens.typography.body.into(), at.tokens.colors.secondary);
    let chosen = Rc::new(RefCell::new(Chosen::of(&crate::cloud::avatar(cx))));
    let now = avatar::image(&[crate::cloud::avatar(cx)], LARGE);
    let large = NSImageView::imageViewWithImage(&now, mtm);
    large.widthAnchor().constraintEqualToConstant(LARGE).setActive(true);
    large.heightAnchor().constraintEqualToConstant(LARGE).setActive(true);
    sheet.row("Picture", &large);
    grid(&mut sheet, "Face", "face", &avatar::faces().collect::<Vec<_>>(), FACE, 5, mtm);
    grid(&mut sheet, "Color", "colour", &avatar::colours().collect::<Vec<_>>(), COLOUR, 7, mtm);
    sheet.button("photo", "Choose Photo…", true, false, false);
    sheet.button("shuffle", "Shuffle", true, false, false);
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("apply", "Save", true, true, false);
    sheet.footer(&["shuffle", "cancel", "apply"], Some("photo"));
    show(&sheet, &large, &chosen.borrow());
    large.setImage(Some(&now));
    let window = at.window.clone();
    Form::present((sheet, Default::default()), &window, None, &at.tokens, cx, move |form, action, cx| {
        match (action.split_once(':'), action) {
            (Some(("face", face)), _) => {
                let mut chosen = chosen.borrow_mut();
                (chosen.face, chosen.photo) = (face.into(), None);
            }
            (Some(("colour", colour)), _) => {
                let mut chosen = chosen.borrow_mut();
                (chosen.colour, chosen.photo) = (colour.into(), None);
            }
            (_, "shuffle") => {
                let one = |all: Vec<&'static str>, not: &str| {
                    let all: Vec<_> = all.into_iter().filter(|one| *one != not).collect();
                    let at = pm_project_history::new_project_id().bytes().fold(0usize, |n, b| n.wrapping_mul(31) + usize::from(b));
                    all[at % all.len()].to_owned()
                };
                let mut chosen = chosen.borrow_mut();
                chosen.face = one(avatar::faces().collect(), &chosen.face);
                chosen.colour = one(avatar::colours().collect(), &chosen.colour);
                chosen.photo = None;
            }
            (_, "photo") => {
                let file = crate::platform::typed_file(&form.open.sheet.window, "Choose a picture of you.", &["public.image"]);
                let (form, chosen, large) = (form.clone(), chosen.clone(), large.clone());
                return cx
                    .spawn(async move |_| {
                        let Ok(Some(path)) = file.recv().await else { return };
                        match photo(&path) {
                            Ok(png) => {
                                let id = pm_project_history::new_project_id();
                                avatar::keep(&id, &png);
                                chosen.borrow_mut().photo = Some((id, png));
                                show(&form.open.sheet, &large, &chosen.borrow());
                            }
                            Err(why) => form.failed("apply", why),
                        }
                    })
                    .detach();
            }
            (_, "apply") => {
                form.wait("apply");
                let (new, form) = (chosen.borrow().send(), form.clone());
                return super::run(
                    cx,
                    move |cloud| {
                        let now = avatars::of(Some(&cloud.set_avatar(new)?));
                        // Here at once: this person sees it first.
                        for id in avatar::missing([&now]) {
                            if let Some(id) = pm_cloud_client::wire::Uuid::new(&id) {
                                avatar::keep(id.as_str(), &cloud.photo(&id)?);
                            }
                        }
                        Ok(now)
                    },
                    move |answer, cx| match answer {
                        Ok(now) => {
                            form.close();
                            crate::cloud::has_avatar(now, cx);
                            super::refresh(cx);
                        }
                        Err(error) => form.failed("apply", &super::why(&error)),
                    },
                );
            }
            _ => return,
        }
        show(&form.open.sheet, &large, &chosen.borrow());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_goes_square_small_and_without_what_else_the_file_says() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("wide.png");
        image::RgbaImage::from_fn(600, 400, |x, _| image::Rgba([if (100..500).contains(&x) { 200 } else { 0 }, 0, 0, 255])).save(&path).unwrap();
        let png = photo(&path).unwrap();
        let read = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(read.dimensions(), (PHOTO_SIDE, PHOTO_SIDE));
        assert!(read.pixels().all(|p| p.0[0] > 150), "only the middle of it");
        std::fs::write(&path, "no picture").unwrap();
        assert!(photo(&path).is_err());
    }
}
