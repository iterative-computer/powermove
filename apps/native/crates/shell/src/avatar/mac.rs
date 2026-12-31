//! A person's picture: the one their account has, wherever they are shown. A
//! drawn face in a colour, or a photo of their own, in a rounded square;
//! several people stand as one stack ([`pm_design::stack`]).
//!
//! The faces are @winkfold/avatars 2.6.1, pack `bauhaus` (MIT,
//! `assets/avatars/LICENSE`), drawn here from our own copies.
use crate::settings_window::bitmap_image;
use objc2::{AnyThread as _, MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityImageRole, NSAttributedStringNSStringDrawing as _, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace,
    NSFont, NSFontAttributeName, NSFontWeightSemibold, NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSImageView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use pm_design::stack::{FACES as MOST, OVERLAP, squares};
pub use pm_design::stack::width;
use resvg::{
    tiny_skia::{BlendMode, FillRule, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Transform},
    usvg,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

macro_rules! faces {
    ($($name:literal),* $(,)?) => {
        const FACES: &[(&str, &str)] = &[$(($name, include_str!(concat!("../../assets/avatars/", $name, ".svg")))),*];
    };
}
faces!(
    "dizzy", "clover", "cuppa", "fizz", "frill", "pip", "chime", "fiddle", "quill", "torch", "skip", "crimp", "flint",
    "notch", "prong", "slink", "curl", "drift", "plop", "vault", "flare", "dawn", "glint", "nova", "streak",
);
/// The pack's own colours: of the body, what is drawn on it, and the edge.
const COLOURS: [(&str, [&str; 3]); 6] = [
    ("yellow", ["#FFD531", "#FA8815", "#D45113"]),
    ("green", ["#C5DA62", "#689E44", "#356943"]),
    ("pink", ["#F599B6", "#DD487A", "#A3235B"]),
    ("red", ["#F6334A", "#A61040", "#6C1136"]),
    ("blue", ["#A1CAD7", "#4486AB", "#285579"]),
    ("orange", ["#FF641B", "#C93420", "#942039"]),
];
/// The names of the faces and of the colours any of them comes in.
pub fn faces() -> impl Iterator<Item = &'static str> {
    FACES.iter().map(|(name, _)| *name)
}
pub fn colours() -> impl Iterator<Item = &'static str> {
    COLOURS.iter().map(|(name, _)| *name)
}

/// As the cloud says it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum Avatar {
    Face { face: String, colour: String },
    /// By its id, as [`keep`] has it.
    Photo { photo: String },
    /// Of an account that is gone, or not known yet: an empty square.
    #[default]
    Unknown,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub avatar: Avatar,
}

static PHOTOS: LazyLock<Mutex<HashMap<String, Arc<Pixmap>>>> = LazyLock::new(Mutex::default);
/// Takes a photo in; from then on it is drawn where it was empty.
pub fn keep(id: &str, bytes: &[u8]) {
    let Ok(image) = image::load_from_memory(bytes) else { return };
    let image = image.to_rgba8();
    let Some(mut photo) = Pixmap::new(image.width(), image.height()) else { return };
    for (to, from) in photo.pixels_mut().iter_mut().zip(image.pixels()) {
        let [r, g, b, a] = from.0;
        *to = resvg::tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
    }
    PHOTOS.lock().unwrap_or_else(PoisonError::into_inner).insert(id.into(), Arc::new(photo));
}
/// The photos of `people` that aren't here, each once.
pub fn missing<'a>(people: impl IntoIterator<Item = &'a Avatar>) -> Vec<String> {
    let photos = PHOTOS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut out: Vec<String> = vec![];
    for one in people {
        if let Avatar::Photo { photo } = one
            && !photos.contains_key(photo)
            && !out.contains(photo)
        {
            out.push(photo.clone());
        }
    }
    out
}

/// Of its side: the corner's radius, and the gap cut round the next one in a
/// stack.
const CORNER: f32 = 0.24;
/// The corner's radius of one `side` points across.
pub fn corner(side: f64) -> f64 {
    side * f64::from(CORNER)
}
const GAP: f32 = 0.07;

fn square(x: f32, y: f32, side: f32, radius: f32) -> Option<Path> {
    // A quarter circle as a cubic.
    let k = radius * 0.4477;
    let (r, b) = (x + side, y + side);
    let mut path = PathBuilder::new();
    path.move_to(x + radius, y);
    path.line_to(r - radius, y);
    path.cubic_to(r - k, y, r, y + k, r, y + radius);
    path.line_to(r, b - radius);
    path.cubic_to(r, b - k, r - k, b, r - radius, b);
    path.line_to(x + radius, b);
    path.cubic_to(x + k, b, x, b - k, x, b - radius);
    path.line_to(x, y + radius);
    path.cubic_to(x, y + k, x + k, y, x + radius, y);
    path.close();
    path.finish()
}
fn one(avatar: &Avatar, side: u32) -> Option<Pixmap> {
    let mut out = Pixmap::new(side, side)?;
    let s = side as f32;
    let empty = |out: &mut Pixmap| {
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color_rgba8(128, 124, 118, 72);
        out.fill_path(&square(0., 0., s, s * CORNER)?, &paint, FillRule::Winding, Transform::identity(), None);
        Some(())
    };
    match avatar {
        Avatar::Face { face, colour } => {
            let drawing = FACES.iter().find(|(name, _)| name == face);
            let colour = COLOURS.iter().find(|(name, _)| name == colour);
            let (Some((_, drawing)), Some((_, [body, ink, rim]))) = (drawing, colour) else {
                // One that came with a newer app.
                empty(&mut out)?;
                return Some(out);
            };
            let drawing = drawing.replace("{body}", body).replace("{ink}", ink).replace("{rim}", rim);
            let tree = usvg::Tree::from_str(&drawing, &usvg::Options::default()).ok()?;
            let scale = s / tree.size().width();
            resvg::render(&tree, Transform::from_scale(scale, scale), &mut out.as_mut());
        }
        Avatar::Photo { photo } => match PHOTOS.lock().unwrap_or_else(PoisonError::into_inner).get(photo).cloned() {
            Some(photo) => {
                // Its middle, as large as it fills the square.
                let (w, h) = (photo.width() as f32, photo.height() as f32);
                let scale = s / w.min(h);
                let to = Transform::from_translate((s - w * scale) / 2., (s - h * scale) / 2.).pre_scale(scale, scale);
                let paint = PixmapPaint { quality: resvg::tiny_skia::FilterQuality::Bicubic, ..PixmapPaint::default() };
                out.draw_pixmap(0, 0, (*photo).as_ref(), &paint, to, None);
                let mut mask = Mask::new(side, side)?;
                mask.fill_path(&square(0., 0., s, s * CORNER)?, FillRule::Winding, true, Transform::identity());
                out.apply_mask(&mask);
            }
            None => empty(&mut out)?,
        },
        Avatar::Unknown => empty(&mut out)?,
    }
    Some(out)
}
/// "+1": the square after the faces, for those a stack doesn't show.
fn more(people: usize, side: u32) -> Option<Pixmap> {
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
/// The first two of `of` and how many more there are, each over the end of the
/// one before with a gap cut round it, so the stack stands on any ground.
fn stack(of: &[Avatar], side: f64, scale: f64) -> Option<Pixmap> {
    let px = (side * scale).round().max(1.);
    let mut out = Pixmap::new((width(of.len(), side) * scale).round().max(1.) as u32, px as u32)?;
    for n in 0..squares(of.len()) {
        let x = (n as f64 * px * (1. - OVERLAP)).round();
        if n > 0 {
            let gap = px as f32 * GAP;
            let cut = square(x as f32 - gap, -gap, px as f32 + 2. * gap, (px as f32) * CORNER + gap)?;
            let paint = Paint { anti_alias: true, blend_mode: BlendMode::Clear, ..Paint::default() };
            out.fill_path(&cut, &paint, FillRule::Winding, Transform::identity(), None);
        }
        let drawn = if n < MOST { one(&of[n], px as u32) } else { more(of.len() - MOST, px as u32) };
        out.draw_pixmap(x as i32, 0, drawn?.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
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
/// The same as straight BGRA pixels, for a surface that isn't AppKit's:
/// width, height and bytes.
pub fn pixels(of: &[Avatar], side: f64, scale: f64) -> Option<(u32, u32, Vec<u8>)> {
    let drawn = stack(of, side, scale)?;
    let straight = drawn.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.blue(), c.green(), c.red(), c.alpha()]
    });
    Some((drawn.width(), drawn.height(), straight.collect()))
}
/// The same for GPUI, `side` pixels across, kept once drawn.
pub fn painted(avatar: &Avatar, side: u32) -> Option<Arc<gpui::RenderImage>> {
    faded(std::slice::from_ref(avatar), side, 1.)
}
/// The stack of `of` as it comes in: `there` (0 to 1) of it, in a few steps.
pub fn faded(of: &[Avatar], side: u32, there: f32) -> Option<Arc<gpui::RenderImage>> {
    const STEPS: f32 = 12.;
    thread_local! {
        static DRAWN: RefCell<HashMap<(Vec<Avatar>, u32, u16), Arc<gpui::RenderImage>>> = RefCell::default();
    }
    let step = (there.clamp(0., 1.) * STEPS).round() as u16;
    let key = (of.to_vec(), side, step);
    if let Some(drawn) = DRAWN.with(|drawn| drawn.borrow().get(&key).cloned()) {
        return Some(drawn);
    }
    let (w, h, mut bgra) = pixels(of, side.into(), 1.)?;
    for alpha in bgra.iter_mut().skip(3).step_by(4) {
        *alpha = (u16::from(*alpha) * step / STEPS as u16) as u8;
    }
    let image = Arc::new(gpui::RenderImage::new([image::Frame::new(image::RgbaImage::from_raw(w, h, bgra)?)]));
    // A photo that is on its way isn't this one's picture yet.
    if missing(of).is_empty() {
        DRAWN.with(|drawn| drawn.borrow_mut().insert(key, image.clone()));
    }
    Some(image)
}
/// Somebody's picture, `side` points across.
pub fn element(avatar: &Avatar, side: f32) -> gpui::Div {
    use gpui::{ParentElement as _, Styled as _, px};
    // Drawn for the sharpest screen; it is small.
    let drawn = painted(avatar, (side * 2.) as u32);
    gpui::div().flex_none().size(px(side)).children(drawn.map(|drawn| gpui::img(drawn).size(px(side))))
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
/// "Ana Reyes", "Ana Reyes and Kit Lindqvist", "Ana Reyes and 3 others".
pub fn names<'a>(of: impl IntoIterator<Item = &'a str>) -> String {
    match of.into_iter().collect::<Vec<_>>().as_slice() {
        [] => "Someone".into(),
        [one] => (*one).into(),
        [one, two] => format!("{one} and {two}"),
        [one, rest @ ..] => format!("{one} and {} others", rest.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn face(face: &str, colour: &str) -> Avatar {
        Avatar::Face { face: face.into(), colour: colour.into() }
    }
    #[test]
    fn every_face_is_drawn_in_every_colour_and_none_is_empty() {
        let empty = one(&Avatar::Unknown, 32).unwrap();
        let mut seen = HashSet::new();
        for name in faces() {
            for colour in colours() {
                let drawn = one(&face(name, colour), 32).unwrap();
                assert_ne!(drawn.data(), empty.data(), "{name}");
                assert!(seen.insert(drawn.data().to_vec()), "{name} in {colour} looks like another");
                assert_eq!(drawn.pixel(0, 0).unwrap().alpha(), 0, "{name} has round corners");
            }
        }
        assert_eq!(seen.len(), 150);
        assert_eq!(one(&face("from a newer app", "green"), 32).unwrap().data(), empty.data());
    }
    #[test]
    fn a_stack_shows_two_and_how_many_more_and_the_ground_between_them() {
        let people = |n| vec![face("dizzy", "yellow"); n];
        assert_eq!([0, 1, 2, 3, 5].map(|n| width(n, 20.)), [20., 20., 37., 54., 54.]);
        let drawn = |n| stack(&people(n), 20., 2.).unwrap();
        assert_eq!((drawn(5).width(), drawn(5).height()), (108, 40));
        let clear = |x: u32| drawn(5).pixel(x, 20).unwrap().alpha() == 0;
        assert!((20..40).any(clear), "there is a gap before the second");
        // Two are the two of them; the third square is a number.
        // Round its corners the one before is still seen.
        let square = |n: usize, at: u32| {
            let drawn = drawn(n);
            (6..34).flat_map(|y| (6..34).map(move |x| (x, y))).map(|(x, y)| drawn.pixel(at + x, y).unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(square(2, 34), square(1, 0));
        let [one, two, dozen] = [3, 4, 14].map(|n| square(n, 68));
        assert!(one != square(1, 0) && one != two && two != dozen);
        // Written in white, and inside its square.
        for number in [one, two, dozen] {
            let white: Vec<_> = number.iter().enumerate().filter(|(_, p)| p.red() > 200).map(|(at, _)| at / 28).collect();
            assert!(!white.is_empty() && !white.contains(&0) && !white.contains(&27), "{white:?}");
        }
    }
    #[test]
    fn a_photo_is_shown_once_it_is_here() {
        let mine = Avatar::Photo { photo: "a-photo".into() };
        let before = one(&mine, 16).unwrap();
        assert_eq!(missing([&mine, &mine, &Avatar::Unknown]), ["a-photo"]);
        let mut png = std::io::Cursor::new(vec![]);
        image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 40, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        keep("a-photo", png.get_ref());
        assert!(missing([&mine]).is_empty());
        let after = one(&mine, 16).unwrap();
        assert_ne!(before.data(), after.data());
        let middle = after.pixel(8, 8).unwrap();
        assert_eq!((middle.red(), middle.alpha()), (200, 255));
    }
    #[test]
    fn it_is_read_as_the_cloud_says_it() {
        let read = |said| serde_json::from_value::<Avatar>(said).unwrap_or_default();
        assert_eq!(read(serde_json::json!({ "face": "pip", "colour": "blue" })), face("pip", "blue"));
        assert_eq!(read(serde_json::json!({ "photo": "a" })), Avatar::Photo { photo: "a".into() });
        assert_eq!((read(serde_json::json!(null)), read(serde_json::json!({ "film": 1 }))), (Avatar::Unknown, Avatar::Unknown));
        assert_eq!(serde_json::to_value(face("pip", "blue")).unwrap(), serde_json::json!({ "face": "pip", "colour": "blue" }));
    }
    #[test]
    fn several_people_read_as_the_first_and_how_many_more() {
        assert_eq!(names(["ana"]), "ana");
        assert_eq!(names(["ana", "kit"]), "ana and kit");
        assert_eq!(names(["ana", "kit", "sam", "lee"]), "ana and 3 others");
    }
}
